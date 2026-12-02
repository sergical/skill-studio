"""Replay the displayed npm package and sync commands from an empty project."""
import contextlib, hashlib, http.server, json, os, shlex, subprocess, sys, tempfile, threading
from pathlib import Path
proof=Path(__file__).parent
run=Path((proof/'verify/current').read_text().strip())
author=Path((proof/'restore-fixture-path').read_text().strip())/'npm-project'
cli=Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory(dir=proof) as tmp:
    work=Path(tmp)
    home=work/'home';home.mkdir()
    env=dict(HOME=str(home),PATH='/opt/homebrew/bin:/usr/bin:/bin',CI='1',GIT_TERMINAL_PROMPT='0',SKILL_STUDIO_TELEMETRY='0',npm_config_cache=str(run/'home/.npm'))
    result=subprocess.run([cli,'pack','show','team-pack','--project-path',author,'--home',home,'--json'],cwd=home,env=env,capture_output=True)
    assert result.returncode==0,(result.stdout,result.stderr)
    packs=json.loads(result.stdout)['data']['packs']
    commands=set(p['install_command'] for p in packs)
    assert commands=={'npm install team-pack@1.0.0 && npx skills sync'},commands
    line=commands.pop()
    print('Install line:',line,flush=True)
    src=author/'node_modules/team-pack'
    subprocess.run(['npm','pack',str(src),'--ignore-scripts','--pack-destination',work],env=env,cwd=home,capture_output=True,check=True)
    tar=(work/'team-pack-1.0.0.tgz').read_bytes()
    class Registry(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path=='/team-pack':
                response=json.dumps({'name':'team-pack','dist-tags':{'latest':'1.0.0'},'versions':{'1.0.0':{
                    'name':'team-pack','version':'1.0.0','dist':{'shasum':hashlib.sha1(tar).hexdigest(),'tarball':base+'/tarball.tgz'}}}}).encode()
            elif self.path=='/tarball.tgz': response=tar
            else: self.send_error(404); return
            self.send_response(200);self.send_header('Content-Length',str(len(response)));self.end_headers();self.wfile.write(response)
        def log_message(self,*args):pass
    server=http.server.ThreadingHTTPServer(('127.0.0.1',0),Registry)
    base=f'http://127.0.0.1:{server.server_port}'
    threading.Thread(target=server.serve_forever,daemon=True).start()
    project=work/'teammate';project.mkdir()
    (project/'package.json').write_text('{"name":"teammate","version":"1.0.0"}')
    try:
        install,sync=map(shlex.split,line.split(' && '))
        subprocess.run(install,env=dict(env,npm_config_registry=base,npm_config_audit='false'),cwd=project,capture_output=True,check=True)
        sync[1]='skills@1.8.1'
        subprocess.run([*sync,'--no-frozen-lockfile','-a','universal','-y'],env=dict(env,npm_config_offline='true'),cwd=project,capture_output=True,check=True)
    finally:
        server.shutdown();server.server_close()
    expected=json.loads((author/'skills-lock.json').read_bytes())['skills']
    actual=json.loads((project/'skills-lock.json').read_bytes())['skills']
    assert expected==actual,(expected,actual)
    print('Restored the shipped skill and the pinned Git dependency with identical lock rows.')
