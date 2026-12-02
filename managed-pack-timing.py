"""Exercise a real installed skill, an independently advanced Git branch, and Activity Undo."""
import importlib.util
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
import tomllib

assets=Path(__file__).resolve().parent
receipt=Path((assets/'verify/current').read_text().strip())
binary=Path(sys.argv[1]).resolve()
action,owner=sys.argv[2:4]
repeats=int(sys.argv[4]) if len(sys.argv)>4 else 5
name='alpha' if owner=='dotagents' else 'bench-skill-00'
driver=Path('.agents/skills/verify-skill-studio/scripts/mcp_call.py').resolve()
spec=importlib.util.spec_from_file_location('writes', Path('tools/perf-writes.py').resolve())
writes=importlib.util.module_from_spec(spec)
spec.loader.exec_module(writes)
def git(cwd,*args):
    return subprocess.check_output(['git','-C',cwd,*args],text=True,stderr=subprocess.PIPE).strip()
measurements={}
with tempfile.TemporaryDirectory(dir=assets,prefix='lifecycle-') as temp:
    root=Path(temp)
    repos=root/'srv'
    repos.mkdir()
    (repos/'owner').mkdir()
    remote=repos/'owner/pack.git'
    fixture=assets/'upstream' if owner=='dotagents' else receipt/'pack/srv/pack.git'
    git(root,'clone','-q','--bare',fixture,remote)
    git(remote,'config','uploadpack.allowFilter','true')
    pin='v1' if owner=='dotagents' else 'moving'
    start=git(remote,'rev-parse','v1' if owner=='dotagents' else 'team-v1')
    git(root,'clone','-q',remote,root/'work')
    work=root/'work'
    git(work,'checkout','-q','--detach',start)
    upstream=work/'skills'/name
    updated=upstream/'SKILL.md'
    if action=='undo-unrelated':
        (work/'README.md').write_text('New package documentation.\n')
    else:
        updated.write_bytes(updated.read_bytes()+b'\nThe upstream edit.\n')
        (upstream/'GUIDE.md').write_text('New upstream guide.\n')
    if action=='pack-pull' and owner=='dotagents':
        beta=work/'skills/beta/SKILL.md'
        beta.write_bytes(beta.read_bytes()+b'\nUpdated managed sibling.\n')
    git(work,'add','.')
    git(work,'-c','user.name=Fixture','-c','user.email=fixture@example.invalid','commit','-qm','Change the upstream guide')
    new=git(work,'rev-parse','HEAD')
    git(work,'push','-q','origin',new+':refs/heads/next')
    ref='refs/tags/v1' if owner=='dotagents' else 'refs/heads/moving'
    git(remote,'update-ref',ref,start)
    server,url=writes.serve_git(repos)
    url+='/owner/pack.git'
    try:
        seed=root/'seed'
        if owner=='dotagents':
            subprocess.run(['cp','-cR',assets/'wildcard-proof-home',seed],check=True)
            for original in ('.git',''):
                old='https://github.com/getsentry/ss-probe'+original
                conf=seed/'.gitconfig'
                git(seed,'config','--file',conf,'--fixed-value','--unset-all','url.'+(assets/'upstream').resolve().as_uri()+'.insteadOf',old)
                git(seed,'config','--file',conf,'--add','url.'+url+'.insteadOf',old)
        else:
            seed.mkdir()
            subprocess.run(['cp','-cR',receipt/'home/.npm',seed/'.npm'],check=True)
        def env(home):
            return dict(HOME=str(home),PATH=f"{assets/'cost-bin'}:/opt/homebrew/bin:/usr/bin:/bin",SKILL_STUDIO_TELEMETRY='0',LANG='en_US.UTF-8',GIT_TERMINAL_PROMPT='0',CI='1',GIT_CONFIG_NOSYSTEM='1',npm_config_offline='true')
        if owner=='skills':
            setup=subprocess.run([binary,'pack','add',url,'--skill',name,'--ref',pin,'--json','--home',seed],cwd=seed,env=env(seed),capture_output=True)
            assert setup.returncode==0,setup.stdout+setup.stderr
        for surface in ('cli','mcp'):
            for n in range(repeats):
                git(remote,'update-ref',ref,start)
                folder=root/f'{surface}-{n}'
                folder.mkdir()
                home=folder/'home'
                subprocess.run(['cp','-cR',seed,home],check=True)
                skill=home/'.agents/skills'/name/'SKILL.md'
                original=skill.read_bytes()
                edits=original+b'\nThe local edit.\n'
                skill.write_bytes(original)
                def ledger():
                    d=home/'.agents'
                    if owner=='skills': return json.loads((d/'.skill-lock.json').read_bytes())['skills'].get(name)
                    return tomllib.loads((d/'agents.lock').read_text())['skills'].get(name)
                before=ledger()
                assert before,before
                def call(tool,args,params,measure=True):
                    raw=folder/'output.raw'
                    cmd=([binary,*args,'--json','--home',home] if surface=='cli' else [sys.executable,driver,folder,binary,tool,json.dumps(params),raw])
                    count=lambda:len((receipt/'npx.log').read_bytes().splitlines())
                    prior=count(); clock=time.monotonic()
                    child=subprocess.run(cmd,cwd=home,env=env(home),capture_output=True)
                    ms=round(1000*(time.monotonic()-clock))
                    assert child.returncode==0,(cmd,child.stdout,child.stderr)
                    value=json.loads(child.stdout)
                    assert value['status']=='ok',value
                    event=value.get('event_id') or value['data'].get('event_id')
                    if tool=='pack_update':
                        rows=value['data']['steps']
                        event=next((row['state'].get('event_id') for row in rows if row['skill']==name),None)
                    if tool=='restore_event': assert event,value
                    if measure:
                        events=sum(r['state']['state']=='done' for r in value['data']['steps']) if tool=='pack_update' else int(event is not None)
                        job=tool+' preview' if params.get('dry_run') else tool
                        measurements.setdefault((surface,job),[]).append((ms,count()-prior,events,len(child.stdout) if surface=='cli' else raw.stat().st_size))
                    return value['data'],event
                pack=before.get('sourceUrl') or before['source']
                shown,_=call('pack_show',['pack','show',pack],{'source':pack})
                assert any(member['name']==name for row in shown['packs'] for member in row['skills']),shown
                plan,_=call('pack_update',['pack','update',pack,'--dry-run'],{'source':pack,'dry_run':True})
                assert any(row['skill']==name and row['state']['state']=='planned' for row in plan['steps']),plan
                update,event=call('pack_update',['pack','update',pack],{'source':pack})
                assert any(row['skill']==name and row['state']['state']=='done' for row in update['steps']),update
                assert skill.read_bytes()==original
                print(surface,n+1,'managed pack show, preview, update passed',flush=True)
                shutil.rmtree(folder)
    finally:
        server.shutdown()
        server.server_close()
for (surface,tool),runs in measurements.items():
    print(surface,tool,'median [ms, npx calls, journal events, bytes]',[statistics.median(x) for x in zip(*runs)])
