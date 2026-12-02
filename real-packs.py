from pathlib import Path
import subprocess, os, sys
root=Path(__file__).parent
verify=root/'verify'
run=Path((verify/'current').read_text().strip())
up=run/'pack/work'
env=dict(PATH=os.environ['PATH'],HOME=str(run/'home'),GIT_CONFIG_GLOBAL='/dev/null',GIT_CONFIG_NOSYSTEM='1',SKILL_STUDIO_TELEMETRY='0')
def git(*args):
    subprocess.run(['git','-c','user.name=Fixture','-c','user.email=fixture@example.invalid','-c','core.hooksPath=/dev/null',*map(str,args)],cwd=up,env=env,check=True)
(up/'agents').mkdir()
for name in ['reviewer','planner']:
    (up/'agents'/f'{name}.md').write_text(f'---\nname: {name}\ndescription: {name.title()} for pack verification\n---\nAssist with this role.\n')
git('add','agents'); git('commit','-m','add two subagents'); git('push',run/'pack/srv/pack.git','main')
src=run/'pack/srv/owner';src.mkdir()
(src/'pack.git').symlink_to('../pack.git')
git('clone','--bare',up,src/'fork.git')
(up/'skills/bench-skill-01/SKILL.md').write_text('---\nname: bench-skill-01\ndescription: Fork content\n---\nNew fork version\n')
git('commit','-am','fork skill update');git('push',src/'fork.git','main')
url=(run/'pack-url').read_text().strip().replace('/pack.git','/owner/pack.git')
(run/'suite-url').write_text(url)
ctl=Path('.agents/skills/verify-skill-studio/scripts/control-skill-studio').absolute()
def ctl_call(*args):
    subprocess.run([ctl,*args],check=True,env=dict(os.environ,SKILL_STUDIO_VERIFY_ROOT=str(verify),SKILL_STUDIO_VERIFY_CLI=str(root/'after-bin/skill-studio')))
ctl_call('cli','--','pack','add',url)
ctl_call('state')
ctl_call('cli','--','pack','show',url,'--remote')
ctl_call('mcp','pack_show',__import__('json').dumps(dict(source=url,remote=True)))
