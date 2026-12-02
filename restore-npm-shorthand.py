"""Restore a teammate project through Skill Studio and undo both installs."""
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

root = Path(__file__).parent
seed = Path((root/'restore-fixture-path').read_text()).resolve() / 'npm-project'
run = Path((root/'verify/current').read_text().strip())
cli = Path(sys.argv[1]).resolve()
driver = Path('.agents/skills/verify-skill-studio/scripts/mcp_call.py').resolve()
iterations = int(sys.argv[2]) if len(sys.argv) > 2 else 5
lock = (seed/'skills-lock.json').read_bytes()
names = sorted(json.loads(lock)['skills'])
samples = {}
for surface in ['cli', 'mcp']:
    for attempt in range(iterations):
        with tempfile.TemporaryDirectory(dir=root) as folder:
            here = Path(folder)
            home = here/'home'
            project = home/'team'
            project.mkdir(parents=True)
            subprocess.run(['cp','-cR',run/'home/.npm',home/'.npm'],check=True)
            (project/'package.json').write_bytes((seed/'package.json').read_bytes())
            subprocess.run(['cp','-cR',seed/'node_modules',project/'node_modules'],check=True)
            env = dict(HOME=str(home), PATH=f"{root/'cost-bin'}:/opt/homebrew/bin:/usr/bin:/bin",
                       npm_config_offline='true', GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL='/dev/null',
                       GIT_TERMINAL_PROMPT='0', SKILL_STUDIO_TELEMETRY='0', CI='1')
            def call(kind,args,tool,request):
                raw = here/'reply.raw'
                argv = [cli,*args,'--home',home,'--json'] if surface=='cli' else [sys.executable,driver,here,cli,tool,json.dumps(request),raw]
                count=lambda: len((run/'npx.log').read_bytes().splitlines())
                before=count()
                t=time.monotonic()
                proc=subprocess.run(argv,env=env,cwd=project,capture_output=True)
                elapsed=round(1000*(time.monotonic()-t))
                reply=json.loads(proc.stdout)
                assert proc.returncode==0 and reply['status']=='ok',(reply, proc.stderr.decode())
                steps=reply.get('data',{}).get('steps',[])
                events=sum(s['state']['state']=='done' for s in steps) if tool=='pack_restore' else 1
                samples.setdefault((surface,kind),[]).append((elapsed,count()-before,events,len(proc.stdout) if surface=='cli' else raw.stat().st_size))
                return reply['data']
            req={'project_path':str(project),'agents':['claude-code']}
            args=['pack','restore','--project-path',project,'--agent','claude-code']
            result=call('preview',[*args,'--dry-run'],'pack_restore',dict(req,dry_run=True))
            assert sorted(s['skill'] for s in result['steps'] if s['state']['state']=='planned')==names,result
            assert not (project/'.agents').exists() and not (project/'skills-lock.json').exists()
            result=call('confirm',args,'pack_restore',dict(req,dry_run=False))
            events=[s['state']['event_id'] for s in result['steps'] if s['state']['state']=='done']
            assert len(events)==len(names)
            for name in names:
                contents=Path('.claude/skills')/name/'SKILL.md'
                assert (project/contents).read_bytes()==(seed/contents).read_bytes()
            assert json.loads((project/'skills-lock.json').read_bytes())==json.loads(lock)
            repeat=call('repeat',args,'pack_restore',req)
            assert all(step['state']['state']=='skipped' for step in repeat['steps'])
            assert samples[surface,'repeat'][-1][1:3]==(0,0)
            manifest=project/'node_modules/team-pack/package.json'
            saved=manifest.read_bytes()
            spec=json.loads(saved)
            declaration=spec['skills'][0]
            spec['skills']=[declaration['source']+'#'+declaration['ref']]
            manifest.write_text(json.dumps(spec))
            shorthand=call('repeat shorthand',args,'pack_restore',req)
            assert len(shorthand['steps'])==2 and all(step['state']['state']=='skipped' for step in shorthand['steps'])
            assert samples[surface,'repeat shorthand'][-1][1:3]==(0,0)
            manifest.write_bytes(saved)
            for event in events:
                call('undo',['restore','--event-id',event,'--project',project],'restore_event',{'event_id':event,'project_path':str(project)})
            for name in names:
                assert not (project/'.agents/skills'/name).exists()
                assert not (project/'.claude/skills'/name).is_symlink()
            assert json.loads((project/'skills-lock.json').read_bytes())==json.loads(lock)
            assert (project/'node_modules/team-pack/skills/bundled/SKILL.md').read_bytes()==(seed/'node_modules/team-pack/skills/bundled/SKILL.md').read_bytes()
            frozen=call('confirm from lock',args,'pack_restore',req)
            assert all(step['state']['state']=='done' for step in frozen['steps'])
            assert samples[surface,'confirm from lock'][-1][1:3]==(1,2)
            print(surface,attempt+1,'restored bundled and pinned Git skills from package.json and undid without touching dependencies',flush=True)
for key, rows in samples.items():
    print(*key, 'median ms, npx calls, events, bytes',*[statistics.median(c) for c in zip(*rows)])
