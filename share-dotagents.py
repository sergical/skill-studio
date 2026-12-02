"""Share two pinned dotagents skills into another project's manifest and lock."""
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

root = Path(__file__).parent
cli = Path(sys.argv[1]).resolve()
source = 'getsentry/ss-probe'
names = ['alpha', 'beta']
with tempfile.TemporaryDirectory(dir=root) as temp:
    def initialize(name):
        home = Path(temp) / name
        project = home / 'project'
        project.mkdir(parents=True)
        subprocess.run(['git', 'init', '-q', project], check=True)
        subprocess.run(['cp', '-cR', root/'home/.npm', home/'.npm'], check=True)
        shutil.copyfile(root/'test.gitconfig', home/'.gitconfig')
        env = dict(HOME=str(home), PATH='/opt/homebrew/bin:/usr/bin:/bin',
                   GIT_CONFIG_NOSYSTEM='1', GIT_TERMINAL_PROMPT='0',
                   SKILL_STUDIO_TELEMETRY='0', CI='1')
        subprocess.run(['npx', '-y', '@sentry/dotagents', '--project', 'init', '--agents', 'claude'],
                       cwd=project, env=env, check=True, capture_output=True)
        return home, project, env

    author_home, author, env = initialize('author')
    subprocess.run(['npx', '-y', '@sentry/dotagents', '--project', 'add', source, *names, '--ref', 'v1'],
                   env=env, cwd=author, check=True, capture_output=True)
    result = subprocess.check_output([cli, 'pack', 'show', source, '--json', '--home', author_home,
                                      '--project', author, '--project-path', author], env=env, cwd=author)
    line = json.loads(result)['data']['packs'][0]['install_command']
    print('Install line:', line, flush=True)
    teammate_home, teammate, env = initialize('teammate')
    subprocess.run(shlex.split(line), env=env, cwd=teammate, check=True, capture_output=True)
    manifest = tomllib.loads((teammate/'agents.toml').read_text())['skills']
    assert sorted((r['name'], r.get('ref')) for r in manifest if r['source']==source) == [(n, 'v1') for n in names], manifest
    locked = tomllib.loads((teammate/'agents.lock').read_text())['skills']
    for name in names:
        assert locked[name]['source']==source
        rel = Path('.agents/skills') / name / 'SKILL.md'
        assert (teammate/rel).read_bytes() == (author/rel).read_bytes()
        assert not (teammate_home/rel).exists()
    print('The teammate project installed both named skills at v1. No global skill was added.')
