"""Run a local wildcard pack against the desktop Fork and Un-fork transactions."""
import os, shutil, subprocess, sys, time
from pathlib import Path
root = Path(__file__).parent
home = root / os.environ.get('WILDCARD_FIXTURE_NAME', 'wildcard-proof-home')
assert home.parent == root
project = root / 'project'
binpath = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else None
env = dict(HOME=str(home), PATH='/opt/homebrew/bin:/usr/bin:/bin', GIT_TERMINAL_PROMPT='0',
           GIT_CONFIG_NOSYSTEM='1',FORK_PROOF=str(root), SKILL_STUDIO_TELEMETRY='0',
           LANG='en_US.UTF-8', SHELL='/bin/sh')
def run(*args):
    before=time.monotonic()
    result=subprocess.run(args, env=env, cwd=project, capture_output=True,text=True)
    print('$', *(str(a) for a in args), 'exit', result.returncode,'ms',round((time.monotonic()-before)*1000),flush=True)
    print(result.stdout, result.stderr, flush=True)
    result.check_returncode()
def da(*args):run('/opt/homebrew/bin/npx','-y','@sentry/dotagents',*args)
if binpath is None:
    home.mkdir()
    shutil.copyfile(root/'test.gitconfig',home/'.gitconfig')
    subprocess.run(['cp', '-cR', root/'home/.npm', home/'.npm'],check=True)
    gitref=subprocess.run(['git','-C',root/'upstream','show-ref','--verify','--quiet','refs/tags/v1'])
    if gitref.returncode:
        subprocess.run(['git','-C',root/'upstream','tag','v1'],check=True)
    da('init','--agents','claude')
    da('add','getsentry/ss-probe','--all','--ref','v1')
    sys.exit(0)
alpha=home/'.agents/skills/alpha/SKILL.md'
beta=home/'.agents/skills/beta/SKILL.md'
original=alpha.read_text()
alpha.write_text(original+'\nMy edits.\n')
run(str(binpath),'fork')
assert alpha.read_text().endswith('My edits.\n')
da('install')
assert alpha.read_text().endswith('My edits.\n') and 'Original beta' in beta.read_text()
print('Wildcard install preserved local alpha and refreshed beta.',flush=True)
run(str(binpath),'unfork')
da('install')
assert alpha.read_text() == original and 'Original beta' in beta.read_text()
print('Un-fork restored original alpha and preserved beta.',flush=True)
print((home/'.agents/agents.toml').read_text(),flush=True)
