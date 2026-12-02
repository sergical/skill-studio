"""Loopback MCP catalog fixture. Run directly to print its ephemeral endpoint."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hashlib
import json
import time


def entry(name):
    uri = f"catalog://fixture/{name}/SKILL.md"
    frontmatter = {"name": name, "description": f"Description of {name}"}
    body = (f"---\nname: {name}\ndescription: Description of {name}\n---\n"
            "Reply with the words fixture loaded.\n")
    raw = body.encode("utf-8")
    manifest = [{"uri": uri, "size": len(raw),
                 "digest": "sha256:" + hashlib.sha256(raw).hexdigest()}]
    return {"uri": uri, "frontmatter": frontmatter, "resources": manifest}, body


class CatalogHandler(BaseHTTPRequestHandler):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        method = request["method"]
        cursor = request["params"].get("cursor")
        self.log_message("%s cursor=%r uri=%r", method, cursor, request["params"].get("uri"))
        self.server.calls.append((method, cursor))
        meta = request["params"].get("_meta", {})
        if (self.headers.get("Mcp-Method") != method
                or self.headers.get("MCP-Protocol-Version") != "2026-07-28"
                or meta.get("io.modelcontextprotocol/protocolVersion") != "2026-07-28"
                or not meta.get("io.modelcontextprotocol/clientInfo")
                or self.headers.get("Authorization")):
            self.send_error(400)
            return
        if self.path == "/slow":
            time.sleep(2)
        if self.path in ("/legacy", "/legacy-session"):
            # Older TypeScript and Python servers require a legacy initialize/session.
            error_id, code, message = ((None, -32000, "Bad Request: Server not initialized")
                if self.path == "/legacy" else ("server-error", -32600, "Bad Request: Missing session ID"))
            self.send_response(400)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(json.dumps({"jsonrpc": "2.0", "id": error_id,
                "error": {"code": code, "message": message}}).encode())
            return
        if self.path == "/redirect":
            self.send_response(307)
            self.send_header("Location", "/mcp")
            self.end_headers()
            return
        result = {"resultType": "complete", "ttlMs": 0, "cacheScope": "private"}
        if method == "server/discover":
            result["supportedVersions"] = ["2026-07-28"]
            result["capabilities"] = {} if self.path == "/unsupported" else {
                "resources": {}, "extensions": {"io.modelcontextprotocol/skills": {}}}
        elif method == "skills/list":
            name = "served-check" if cursor is None else "served-notes"
            result["skills"] = [] if self.path == "/empty" else [entry(name)[0]]
            if self.path == "/many" or (self.path in ("/mcp", "/bytes", "/slow") and cursor is None):
                result["nextCursor"] = "next catalog page"
            if self.path == "/bytes":
                result["_meta"] = {"padding": " " * 550_000}
        elif method in ("skills/get", "resources/read"):
            skill, body = entry("served-check")
            if request["params"].get("uri") != skill["uri"]:
                self.send_error(404)
                return
            if method == "skills/get":
                result["skill"] = skill
            else:
                result["contents"] = [{"uri": skill["uri"], "mimeType": "text/markdown", "text": body}]
        else:
            self.send_error(405)
            return
        body = json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}).encode()
        self.send_response(200)
        if self.path == "/stream":
            self.send_header("Content-Type", "text/event-stream")
            body = b"event: message\ndata: " + body + b"\n\n"
        else:
            self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(body)


def server():
    fixture = ThreadingHTTPServer(("127.0.0.1", 0), CatalogHandler)
    fixture.calls = []
    return fixture


if __name__ == "__main__":
    with server() as fixture:
        print(f"http://127.0.0.1:{fixture.server_port}/mcp", flush=True)
        fixture.serve_forever()
