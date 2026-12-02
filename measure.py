"""Run against a live verify-skill-studio fixture with two subagents and a two-segment URL."""
import os, json, shutil, statistics, subprocess, sys, time
from pathlib import Path
base=Path(__file__).parent
run=Path((base/'verify/current').read_text().strip())
url=(run/'suite-url').read_text().strip()
build=Path(sys.argv[1]).resolve()
label=sys.argv[2]
driver=Path('.agents/skills/verify-skill-studio/scripts/mcp_call.py').resolve()
scratch=base/'cost-sample'
scratch.mkdir(exist_ok=True)
toolbin=base/'cost-bin'
toolbin.mkdir(exist_ok=True)
wrapper=toolbin/'npx'
wrapper.write_text('#!/bin/sh\necho "$*" >> "'+str(run/'npx.log')+'"\nexec /opt/homebrew/bin/npx "$@"\n')
wrapper.chmod(0o755)
samples={}
for mode in ['cli','mcp']:
    for index in range(5):
        home=scratch/'home'
        if home.exists():shutil.rmtree(home)
        home.mkdir()
        subprocess.run(['cp','-cR',run/'home/.npm',home/'.npm'],check=True)
        env=dict(HOME=str(home),PATH=str(toolbin)+':/opt/homebrew/bin:/usr/bin:/bin',SKILL_STUDIO_TELEMETRY='0',TMPDIR=os.environ.get('TMPDIR','/tmp'),LANG='en_US.UTF-8')
        for op in ['add','list','show']:
            tool='pack_'+op
            args={'source':url} if op!='list' else {}
            if op!='add':args['remote']=True
            argv=[str(build),'pack',op]+([url] if op!='list' else [])+(['--remote'] if op!='add' else [])+['--json','--home',str(home)]
            raw=scratch/'response.raw'
            if mode=='mcp':argv=[sys.executable,str(driver),str(scratch),str(build),tool,json.dumps(args),str(raw)]
            log=run/'npx.log'
            before_calls=len(log.read_bytes().splitlines())
            start=time.monotonic()
            p=subprocess.run(argv,env=env,cwd=home,capture_output=True,check=True)
            ms=round((time.monotonic()-start)*1000)
            response=json.loads(p.stdout)
            assert response['status']=='ok', response
            after_calls=len(log.read_bytes().splitlines())
            events=sum(bool(s.get('state',{}).get('event_id')) for s in response['data'].get('steps',[]))
            size=raw.stat().st_size if mode=='mcp' else len(p.stdout)
            samples.setdefault(f'{mode} {op}',[]).append([ms,after_calls-before_calls,events,size])
            print(mode,index,op,ms,size,flush=True)
print('MEDIANS',json.dumps({k:[statistics.median(col) for col in zip(*rows)] for k,rows in samples.items()}))
(base/f'{label}-cost.json').write_text(json.dumps(samples))
shutil.rmtree(scratch)
