"""Launch the native debug app and observe its real rendered first-run screen.

The debug window loads its normal dev URL. Serve the built frontend unchanged
except for one observer script in the entry page. Its result arrives from the
WKWebView over the same loopback connection; it has no access to app state.
"""
import functools
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import queue
import subprocess
import tempfile
import threading
from urllib.parse import parse_qs, urlsplit

DIST = Path("apps/desktop/dist").resolve()
APP = Path("target/debug/skill-studio-desktop").resolve()
outcome = queue.Queue()


class FirstRun(SimpleHTTPRequestHandler):
    def do_GET(self):
        request = urlsplit(self.path)
        if request.path == "/nightly-result":
            outcome.put(parse_qs(request.query).get("message", [""])[0])
            self.send_response(204)
            self.end_headers()
            return
        if request.path in ("/", "/index.html"):
            html = (DIST / "index.html").read_text()
            data = html.replace("</body>", '<script src="/nightly-observer.js"></script></body>').encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
        elif request.path == "/nightly-observer.js":
            data = Path(__file__).with_name("first_run_observer.js").read_bytes()
            self.send_response(200)
            self.send_header("Content-Type", "text/javascript")
        else:
            return super().do_GET()
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def main():
    # Refuse to open the desktop window on a developer's logged-in Mac.
    if os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted" or os.environ.get("RUNNER_OS") != "macOS":
        raise SystemExit("Run this story on a GitHub-hosted macOS runner.")
    handler = functools.partial(FirstRun, directory=str(DIST))
    with tempfile.TemporaryDirectory() as home, ThreadingHTTPServer(("127.0.0.1", 1420), handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        env = {
            "HOME": home, "CFFIXED_USER_HOME": home, "SKILL_STUDIO_FIXTURE": home,
            "SKILL_STUDIO_TELEMETRY": "0", "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
            "SHELL": "/bin/zsh", "TMPDIR": os.environ["RUNNER_TEMP"],
        }
        proc = subprocess.Popen([APP], env=env, cwd=home)
        try:
            message = outcome.get(timeout=90)
            print(message, flush=True)
            if not message.startswith("PASS "):
                raise SystemExit(1)
        except queue.Empty:
            raise SystemExit(f"No first-run result from the native app (exit {proc.poll()})")
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
            server.shutdown()


if __name__ == "__main__":
    main()
