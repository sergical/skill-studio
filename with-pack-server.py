"""Run a verification command against its existing disposable HTTP pack; close the server on exit."""
import http.server, importlib.util, subprocess, sys
from pathlib import Path
from urllib.parse import urlsplit
from unittest.mock import patch
root=Path(__file__).parent
run=Path((root/'verify/current').read_text().strip())
port=urlsplit((run/'suite-url').read_text().strip()).port
spec=importlib.util.spec_from_file_location("perf_writes",Path("tools/perf-writes.py").resolve())
module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module)
cls=http.server.ThreadingHTTPServer
with patch.object(http.server,'ThreadingHTTPServer',lambda addr,handler:cls(('127.0.0.1',port),handler)):
    server,_=module.serve_git(run/'pack/srv')
try:
    result=subprocess.run(sys.argv[1:])
finally:
    server.shutdown()
    server.server_close()
raise SystemExit(result.returncode)
