"""Drive Fork and its Activity Undo through the CLI and MCP over a real Git-backed install."""
import json, os, shutil, statistics, subprocess, sys, tempfile, time
from pathlib import Path
p=Path(__file__).parent
run=Path((p/'verify/current').read_text().strip())
source=(run/'suite-url').read_text().strip()
build=Path(sys.argv[1]).resolve()
driver=Path('.agents/skills/verify-skill-studio/scripts/mcp_call.py').resolve()
runs=int(sys.argv[2]) if len(sys.argv)>2 else 5
tool=sys.argv[3] if len(sys.argv)>3 else 'skills'
name='bench-skill-00' if tool=='skills' else 'alpha'
samples={}
with tempfile.TemporaryDirectory(prefix='fork-proof-',dir=p) as tmp:
    root=Path(tmp)
    seed=root/'seed'
    if tool=='dotagents':subprocess.run(['cp','-cR',p/'wildcard-proof-home',seed],check=True)
    else:
        seed.mkdir()
        subprocess.run(['cp','-cR',run/'home/.npm',seed/'.npm'],check=True)
    def env(home):
        return dict(HOME=str(home),PATH=f"{p/'cost-bin'}:/opt/homebrew/bin:/usr/bin:/bin", SKILL_STUDIO_TELEMETRY='0',LANG='en_US.UTF-8',GIT_TERMINAL_PROMPT='0',CI='1',GIT_CONFIG_NOSYSTEM='1',npm_config_offline='true')
    if tool=='skills':subprocess.run([build,'pack','add',source,'--skill',name,'--ref','team-v1','--json','--home',seed],cwd=seed,env=env(seed),capture_output=True,check=True)
    for surface in ('cli','mcp'):
        for attempt in range(runs):
            folder=root/f'{surface}-{attempt}'
            folder.mkdir()
            home=folder/'home'
            subprocess.run(['cp','-cR',seed,home],check=True)
            skill=home/'.agents/skills'/name/'SKILL.md'
            original=skill.read_bytes()
            edited=original+b'\nLocal changes to preserve.\n'
            skill.write_bytes(edited)
            count=lambda:len((run/'npx.log').read_bytes().splitlines())
            def call(toolname,cliargs,arguments):
                raw=folder/'response.raw'
                argv=([build,*cliargs,'--home',home,'--json'] if surface=='cli' else [sys.executable,driver,folder,build,toolname,json.dumps(arguments),raw])
                calls=count();start=time.monotonic()
                response=subprocess.run(argv,env=env(home),cwd=home,capture_output=True)
                elapsed=round((time.monotonic()-start)*1000)
                try: data=json.loads(response.stdout)
                except Exception: raise RuntimeError(response.stderr.decode())
                assert response.returncode==0 and data['status']=='ok',data
                event=data.get('event_id') or data['data'].get('event_id')
                assert event,data
                samples.setdefault(f'{surface} {toolname}',[]).append([elapsed,count()-calls,1,raw.stat().st_size if surface=='mcp' else len(response.stdout)])
                print(surface,toolname,attempt,'ms',elapsed,flush=True)
                return event
            event=call('fork',['fork',name],{'skill':name})
            assert skill.read_bytes()==edited
            registry=json.loads((home/'.agents/skill-studio.json').read_bytes())
            assert registry['forks'][name]['base_commit']
            if tool=='skills':
                lock=home/'.agents/.skill-lock.json'
                assert name not in json.loads(lock.read_bytes())['skills']
            else:
                subprocess.run(['npx','-y','@sentry/dotagents','install'],cwd=home,env=env(home),check=True,capture_output=True)
                assert skill.read_bytes()==edited
            call('restore_event',['restore','--event-id',event],{'event_id':event})
            assert skill.read_bytes()==edited
            assert name not in json.loads((home/'.agents/skill-studio.json').read_bytes()).get('forks',{})
            if tool=='skills':
                assert json.loads(lock.read_bytes())['skills'][name]['ref']=='team-v1'
            else:
                import tomllib
                lock=tomllib.loads((home/'.agents/agents.lock').read_text())
                assert name in lock['skills'] and 'beta' in lock['skills']
            shutil.rmtree(folder)
print('Medians (ms, npx commands, events, bytes)',{k:[statistics.median(col) for col in zip(*rows)] for k,rows in samples.items()})
