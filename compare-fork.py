"""Verify original-only and edited skills after running pack switch-source on a local smart HTTP pack."""
import json, os, subprocess
from pathlib import Path
proof=Path(__file__).parent
run=Path((proof/'verify/current').read_text().strip())
old=(run/'suite-url').read_text().strip()
new=old.replace('/pack.git','/fork.git')
work=run/'pack/work'
original=run/'pack/srv/pack.git'
head=subprocess.check_output(['git','--git-dir',original,'rev-parse','refs/heads/main'],text=True).strip()
subprocess.run(['git','-C',work,'switch','-c','original-only-proof',head],check=True)
skill=work/'skills/upstream-only'
skill.mkdir()
(skill/'SKILL.md').write_text('---\nname: upstream-only\ndescription: Ships only in the original\n---\nOriginal-only skill.\n')
subprocess.run(['git','-C',work,'add','skills/upstream-only'],check=True)
subprocess.run(['git','-C',work,'-c','user.name=Fixture','-c','user.email=fixture@example.invalid','commit','-m','Add upstream-only skill'],check=True)
subprocess.run(['git','-C',work,'push',original,'HEAD:refs/heads/main'],check=True)
ctl=Path('.agents/skills/verify-skill-studio/scripts/control-skill-studio').resolve()
env=dict(os.environ,SKILL_STUDIO_VERIFY_ROOT=str(proof/'verify'),SKILL_STUDIO_VERIFY_CLI=str(proof/'after-bin/skill-studio'))
for command in [('cli','--','pack','show',new,'--remote'),('mcp','pack_show',json.dumps(dict(source=new,remote=True)))]:
    output=subprocess.check_output([ctl,*command],env=env,text=True)
    reply=next(json.loads(line) for line in output.splitlines() if line.startswith('{'))
    original=reply['data']['packs'][0]['original']
    assert original['source']==old and original['differs']==['bench-skill-01'] and original['not_in_source']==['upstream-only'],original
    print(command[0],json.dumps(original,sort_keys=True))
