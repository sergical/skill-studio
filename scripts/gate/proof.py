"""Intent and exact-commit review proof."""
import json
from pathlib import Path
import re
import subprocess
from gate import gh, git, matches, state_path

# "Weaken" means that a break which a check, a test or a merge rule stops today
# could merge after this PR. The README has the cases that are a "no".
QUESTION = 'Does this PR remove, skip or weaken any check, test, or merge rule?'


def local_state():
    path = state_path()
    return json.loads(path.read_text()) if path.exists() else {}


def start(args, cfg=None):
    intent = args.intent or args.issue
    if not intent:
        raise ValueError('Supply an intent or --issue URL')
    if args.issue and (not re.fullmatch(r'https://[^\s]+', args.issue) or (cfg and cfg.get('issue_patterns') and not any(re.fullmatch(p, args.issue) for p in cfg['issue_patterns']))):
        raise ValueError('--issue requires an HTTPS URL')
    state = local_state()
    state['intent'] = intent
    if args.issue:
        state['issue'] = args.issue
    if args.author_model:
        state['author_model'] = args.author_model
    state_path().write_text(json.dumps(state, indent=2) + '\n')
    print('Intent saved for this branch')


def review(args, cfg):
    data = json.loads(Path(args.findings).read_text())
    sha = git('rev-parse', 'HEAD')
    if data.get('head') != sha:
        raise ValueError('Findings must name the current head SHA')
    findings = data.get('findings')
    if not isinstance(findings, list):
        raise ValueError('findings must be an array')
    for finding in findings:
        if finding.get('severity') not in ['low', 'medium', 'high', 'critical'] or not isinstance(finding.get('resolved'), bool):
            raise ValueError('Each finding needs severity and boolean resolved')
    answer = str(data.get('weakens_checks', '')).strip()
    if args.verdict == 'pass' and not re.fullmatch(r'no|yes: [^\s:]+:\d+.*[A-Za-z].*', answer):
        raise ValueError(f'The reviewer must answer: {QUESTION} Put "weakens_checks": "no" or "yes: <file:line, and what is lost>" in the findings')
    author = local_state().get('author_model') or data.get('author_model')
    if author and author.strip().casefold() == args.reviewer.strip().casefold():
        raise ValueError('Reviewer model must differ from author model')
    verdict = 'fail' if any(f['severity'] in ['high', 'critical'] and not f['resolved'] for f in findings) else args.verdict
    open_findings = sum(not f['resolved'] for f in findings)
    state, description = ('success' if verdict == 'pass' else 'failure'), f'{verdict}: {args.reviewer}, {open_findings} open'
    record = {'head': sha, 'reviewer': args.reviewer, 'verdict': verdict, 'state': state, 'weakens_checks': answer, 'findings': findings}
    # A weaker check does not wait for the owner: a revert puts it back. The
    # label puts the PR on the list the owner reads at the next release. It
    # comes before the status, so a PR cannot pass without it.
    if verdict == 'pass' and answer != 'no':
        for pr in gh(f"repos/{cfg['repository']}/commits/{sha}/pulls"):
            gh(f"repos/{cfg['repository']}/issues/{pr['number']}/labels", 'POST', {'labels': ['told:owner']})
    gh(f"repos/{cfg['repository']}/statuses/{sha}", 'POST', {'state': state, 'context': 'gate/review', 'description': description[:140]})
    state_path().with_suffix('.review.json').write_text(json.dumps(record, indent=2) + '\n')
    print(json.dumps(record, indent=2))


# Prose for people. Other Markdown (AGENTS.md, CLAUDE.md, CONTRIBUTING.md,
# skill files, prompts, the gate README) is text agents act on, and gets a
# review like code.
PROSE = ['docs/*.md', 'README.md', '*/README.md', 'CHANGELOG.md']
NOT_PROSE = ['.agents/*', '*/.agents/*', '.claude/*', '*/.claude/*', '.github/*', 'scripts/gate/*',
             *(p + name for name in ['AGENTS.md', 'CLAUDE.md', 'CONTRIBUTING.md', 'SKILL.md'] for p in ['', '*/'])]


def docs_only(cfg):
    """Passes gate/review without a reviewer when the PR changes only prose."""
    sha = git('rev-parse', 'HEAD')
    changed = subprocess.check_output(['git', 'diff', '--name-only', '--no-renames', '-z', git('merge-base', cfg['base'], sha), sha], text=True)
    files = [f for f in changed.split('\0') if f]
    needs_review = [f for f in files if not matches(f, PROSE) or matches(f, NOT_PROSE)]
    if not files or needs_review:
        raise ValueError('Not a docs-only PR, get a review: ' + (', '.join(needs_review[:5]) or 'no changed files'))
    gh(f"repos/{cfg['repository']}/statuses/{sha}", 'POST', {'state': 'success', 'context': 'gate/review', 'description': f'docs only, no review: {len(files)} Markdown file(s)'})
    print(f'gate/review passes without a review: {len(files)} Markdown file(s) under docs/, README or CHANGELOG')


def arguments(sub):
    sub.add_parser('docs-only')
    parser = sub.add_parser('start')
    parser.add_argument('intent', nargs='?')
    parser.add_argument('--issue')
    parser.add_argument('--author-model')
    parser = sub.add_parser('review-status')
    parser.add_argument('--verdict', choices=['pass', 'fail'], required=True)
    parser.add_argument('--reviewer', required=True)
    parser.add_argument('--findings', required=True)
