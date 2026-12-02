"""Measure pack details in a real pinned install, then replay its share command as a teammate."""
import json
import os
import shlex
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
proof = Path(__file__).parent
run = Path((proof / 'verify/current').read_text().strip())
source = (run / 'suite-url').read_text().strip()
build = Path(sys.argv[1]).resolve()
label = sys.argv[2]
driver = Path('.agents/skills/verify-skill-studio/scripts/mcp_call.py').resolve()
with tempfile.TemporaryDirectory(prefix='share-', dir=proof) as folder:
    scratch = Path(folder)
    home = scratch / 'home'
    home.mkdir()
    subprocess.run(['cp','-cR',run/'home/.npm',home/'.npm'],check=True)
    env = dict(HOME=str(home), PATH=f"{proof/'cost-bin'}:/opt/homebrew/bin:/usr/bin:/bin",
               GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null', GIT_TERMINAL_PROMPT='0',
               SKILL_STUDIO_TELEMETRY='0', LANG='en_US.UTF-8', CI='1')
    names = ['bench-skill-00', 'bench-skill-01']
    p = subprocess.run([build, 'pack','add',source,'--ref','team-v1','--skill',names[0],'--skill',names[1],'--home',home,'--json'],env=env,cwd=home,capture_output=True)
    assert p.returncode==0, (p.stdout,p.stderr)
    log = run/'npx.log'
    def count(): return len(log.read_bytes().splitlines())
    cmd = None
    for mode in ('cli','mcp'):
        samples = []
        for index in range(5):
            raw = scratch / 'response.raw'
            argv = ([build,'pack','show',source,'--home',home,'--json'] if mode=='cli' else
                    [sys.executable, driver,scratch,build,'pack_show',json.dumps({'source':source}),raw])
            calls = count()
            start = time.monotonic()
            result = subprocess.run(argv,cwd=home,env=env,capture_output=True,check=True)
            took = round(1000*(time.monotonic()-start))
            data=json.loads(result.stdout)
            assert data['status']=='ok', data
            pack=data['data']['packs'][0]
            assert sorted(s['name'] for s in pack['skills'])==names and pack['ref_pin']=='team-v1',pack
            assert count()==calls
            size = len(result.stdout) if mode=='cli' else raw.stat().st_size
            samples.append([took,0,0,size])
            if label=='after':
                line=pack['install_command']
                assert cmd in (None,line)
                cmd=line
        print(mode,'median ms/npx/events/bytes',*[statistics.median(x) for x in zip(*samples)],flush=True)
    if cmd:
        print('shared command',cmd,flush=True)
        teammate = scratch/'project'
        teammate.mkdir()
        argv = shlex.split(cmd)
        assert argv[:3]==['npx','skills','add']
        # Pin the test runner to the release the app ships. Select an agent non-interactively.
        argv[1]='skills@1.8.1'
        subprocess.run([*argv,'-a','claude-code','-y'],env=env,cwd=teammate,check=True,capture_output=True)
        lock=json.loads((teammate/'skills-lock.json').read_bytes())['skills']
        assert sorted(lock)==names and all(row['ref']=='team-v1' for row in lock.values()),lock
        assert all((teammate/'.claude/skills'/name/'SKILL.md').is_file() for name in names)
        print('Replaying the command restored exactly the two selected skills pinned at team-v1.')
