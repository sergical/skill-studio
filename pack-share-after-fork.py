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
                skill.write_bytes(edits)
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
                        event=next(row['state'].get('event_id') for row in rows if row['skill']==name)
                    if tool not in ('pack_show','pack_update') or tool=='pack_update' and not params.get('dry_run'): assert event,value
                    if measure:
                        events=sum(r['state']['state']=='done' for r in value['data']['steps']) if tool=='pack_update' else int(event is not None)
                        job=tool+' preview' if params.get('dry_run') else tool
                        measurements.setdefault((surface,job),[]).append((ms,count()-prior,events,len(child.stdout) if surface=='cli' else raw.stat().st_size))
                    return value['data'],event
                created,event=call('fork',['fork',name],{'skill':name},False)
                assert created['fork']['base_commit']==start,(created,start)
                assert ledger() is None and skill.read_bytes()==edits
                if action=='unfork':
                    _,event=call('unfork',['fork','undo',name],{'skill':name})
                    row=ledger()
                    assert row and skill.read_bytes()==original
                    installed_ref=row['ref'] if owner=='skills' else row['resolved_ref']
                    assert installed_ref==pin,(row,pin)
                    if owner=='dotagents':
                        manifest=tomllib.loads((home/'.agents/agents.toml').read_text())
                        assert any(entry['name']=='*' and name in entry.get('exclude',[]) for entry in manifest['skills']),manifest
                    print(surface,'Un-fork used',owner,'ref',installed_ref,flush=True)
                else:
                    git(remote,'update-ref',ref,new)
                if action in ('pull','pack-pull'):
                    if action=='pack-pull':
                        pack=created['fork']['origin_source']
                        shown,_=call('pack_show',['pack','show',pack],{'source':pack},False)
                        assert any(member['name']==name and member.get('forked') and member.get('edited') for pack_row in shown['packs'] for member in pack_row['skills']),shown
                        shared=shown['packs'][0].get('install_command')
                        if owner=='dotagents':
                            from shlex import split
                            words=split(shared)
                            assert 'beta' in words and name not in words,shared
                        else:
                            assert shared is None,shared
                        print(surface,owner,'install command:',shared,flush=True)
                        plan,_=call('pack_update',['pack','update',pack,'--dry-run'],{'source':pack,'dry_run':True})
                        assert any(row['skill']==name and row['state']['state']=='planned' for row in plan['steps']),plan
                        assert skill.read_bytes()==edits
                        updated_rows,event=call('pack_update',['pack','update',pack],{'source':pack})
                        row=next(row for row in updated_rows['steps'] if row['skill']==name)
                        assert row['conflicts']==['SKILL.md'],row
                        if owner=='dotagents':
                            sibling=next(r for r in updated_rows['steps'] if r['skill']=='beta')
                            assert sibling['state']['state']=='done',sibling
                            assert (home/'.agents/skills/beta/SKILL.md').read_bytes()==beta.read_bytes()
                            print(surface,'updated managed beta and merged forked alpha in one pack call',flush=True)
                    else:
                        pulled,event=call('pull_upstream',['fork','pull',name],{'skill':name})
                        assert pulled['conflicts']==['SKILL.md'] and 'GUIDE.md' in pulled['added'],pulled
                    merged=skill.read_bytes()
                    assert b'<<<<<<<' in merged and b'The local edit.' in merged and b'The upstream edit.' in merged
                    assert (skill.parent/'GUIDE.md').read_text()=='New upstream guide.\n'
                restored,_=call('restore_event',['restore','--event-id',event],{'event_id':event})
                assert skill.read_bytes()==edits and not (skill.parent/'GUIDE.md').exists()
                if action=='undo-fork':
                    row=ledger()
                    assert restored['pinned_commit']==start,restored
                    if owner=='skills': assert row['ref']==start and row['skillFolderHash']==before['skillFolderHash'],(before,row,start)
                    else: assert row.get('resolved_commit')==start,(before,row,start)
                elif action=='undo-unrelated':
                    row=ledger()
                    assert not restored.get('pinned_commit'),restored
                    if owner=='skills': assert row['ref']==pin and row['skillFolderHash']==before['skillFolderHash'],row
                    else: assert row['resolved_ref']==pin and row['resolved_commit']==new,row
                else: assert ledger() is None
                if action=='pack-pull' and owner=='dotagents':
                    managed_event=sibling['state']['event_id']
                    assert managed_event!=event
                    sibling_file=home/'.agents/skills/beta/SKILL.md'
                    assert sibling_file.read_bytes()==beta.read_bytes()
                    call('restore_event',['restore','--event-id',managed_event],{'event_id':managed_event},False)
                    assert b'Updated managed sibling.' not in sibling_file.read_bytes()
                    assert skill.read_bytes()==edits
                    print(surface,'each Undo preserved the other member and restored its own files',flush=True)
                if action=='unfork':
                    forks=json.loads((home/'.agents/skill-studio.json').read_bytes())['forks']
                    assert forks[name]['base_commit']==start,forks
                    print(surface,'Undo restored editable fork record at',start[:8],flush=True)
                if action=='pull':
                    repeated,_=call('pull_upstream',['fork','pull',name],{'skill':name},False)
                    assert repeated['conflicts']==['SKILL.md'] and (skill.parent/'GUIDE.md').is_file(),repeated
                    print(surface,'Pull after Undo restored the merge base and reproduced the conflict and guide',flush=True)
                if action in ('undo-fork','undo-unrelated'):
                    print(surface,owner, 'Undo pinned_commit',restored.get('pinned_commit'), 'installer ref',row.get('ref') or row.get('resolved_ref'), 'installed version',row.get('skillFolderHash') or row.get('resolved_commit'),flush=True)
                print(surface,n+1,action,owner,'original',start[:8],'new upstream',new[:8],'edits preserved',flush=True)
                shutil.rmtree(folder)
    finally:
        server.shutdown()
        server.server_close()
for (surface,tool),runs in measurements.items():
    print(surface,tool,'median [ms, npx calls, journal events, bytes]',[statistics.median(x) for x in zip(*runs)])
