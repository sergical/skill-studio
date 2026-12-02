"""Prepare a clean teammate checkout and exercise the real project installers."""
from pathlib import Path
import json, os, shutil, subprocess, tempfile, time
root=Path(__file__).parent
run=Path((root/'verify/current').read_text().strip())
fixture=Path(tempfile.mkdtemp(prefix='teammate-',dir=root))
cache=run/'home/.npm'
home=fixture/'home'
home.mkdir()
env=dict(HOME=str(home),PATH='/opt/homebrew/bin:/usr/bin:/bin',npm_config_cache=str(cache),
         npm_config_offline='true',GIT_CONFIG_NOSYSTEM='1',GIT_CONFIG_GLOBAL='/dev/null',
         GIT_TERMINAL_PROMPT='0',DO_NOT_TRACK='1',DISABLE_TELEMETRY='1',CI='1')
url=(run/'suite-url').read_text().strip()
def skills(project,*args):
    start=time.monotonic()
    proc=subprocess.run(['npx','--yes','skills@1.8.1',*args],cwd=project,env=env,capture_output=True,text=True)
    print(*args, 'ms',round((time.monotonic()-start)*1000),'exit',proc.returncode,flush=True)
    if proc.returncode:
        print(proc.stdout,proc.stderr)
        raise SystemExit(proc.returncode)
    return proc.stdout
def raw_skill(path,name,body):
    here=path/name
    here.mkdir(parents=True)
    (here/'SKILL.md').write_text(f'---\nname: {name}\ndescription: Team fixture skill.\n---\n{body}\n')
seed=fixture/'seed'; seed.mkdir()
bare=run/'pack/srv/pack.git'
if subprocess.run(['git','--git-dir',bare,'show-ref','--verify','--quiet','refs/tags/team-v1']).returncode:
    subprocess.run(['git','--git-dir',bare,'tag','team-v1','main'],check=True)
skills(seed,'add',url+'#team-v1','--skill','bench-skill-01','--skill','bench-skill-00','-a','claude-code','-y')
lock=(seed/'skills-lock.json').read_bytes()
locked=json.loads(lock)['skills']
assert len(locked)==2 and all(row['ref']=='team-v1' for row in locked.values()),locked
(fixture/'skills-lock.json').write_bytes(lock)
for attempt in range(1,6):
    teammate=fixture/f'raw-{attempt}';teammate.mkdir()
    (teammate/'skills-lock.json').write_bytes(lock)
    skills(teammate,'install','--dry-run','--frozen-lockfile','--no-cleanup','-a','claude-code','-y')
    assert not (teammate/'.agents').exists()
    skills(teammate,'install','--frozen-lockfile','--no-cleanup','-a','claude-code','-y')
    assert (teammate/'skills-lock.json').read_bytes()==lock
    for name in locked:
        assert (teammate/'.claude/skills'/name).is_symlink()
        assert (seed/'.claude/skills'/name/'SKILL.md').read_bytes()==(teammate/'.agents/skills'/name/'SKILL.md').read_bytes()
# Simulate npm install from a dependency already available in this project.
npm=fixture/'npm-project';pkg=npm/'node_modules'/'team-pack'
raw_skill(pkg/'skills','bundled','Bundled version 1')
(npm/'package.json').write_text(json.dumps({'name':'teammate','dependencies':{'team-pack':'1.0.0'}}))
(pkg/'package.json').write_text(json.dumps({'name':'team-pack','version':'1.0.0','skills':[{'source':url,'ref':'team-v1','skills':['bench-skill-01']}]}))
skills(npm,'sync','--dry-run','--no-frozen-lockfile','--no-cleanup','-a','claude-code','-y')
assert not (npm/'.agents').exists()
skills(npm,'sync','--no-frozen-lockfile','--no-cleanup','-a','claude-code','-y')
rows=json.loads((npm/'skills-lock.json').read_text())['skills']
assert rows['bundled']['sourceType']=='node_modules' and rows['bench-skill-01']['via']=='team-pack' and rows['bench-skill-01']['ref']=='team-v1',rows
print('5 frozen lock restores preserved the lock and both skill contents. npm sync restored a bundled skill and the pinned dependency skill.',flush=True)
(root/'restore-fixture-path').write_text(str(fixture))
