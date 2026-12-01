"""One MCP tool call against `skill-studio mcp` over stdio.

Usage: mcp_call.py <cli> <tool> <json arguments>

Sends initialize, initialized and tools/call, prints the tool result's
structured content (or its text) as one JSON document, and exits 1 when the
call is an error. control-skill-studio runs it in the run's environment.
"""

import json
import subprocess
import sys


def main() -> int:
    cli, tool, raw = sys.argv[1], sys.argv[2], sys.argv[3]
    arguments = json.loads(raw)
    messages = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize",
         "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "verify-skill-studio", "version": "0"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
         "params": {"name": tool, "arguments": arguments}},
    ]
    server = subprocess.Popen([cli, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              text=True)
    assert server.stdin and server.stdout
    for message in messages:
        server.stdin.write(json.dumps(message) + "\n")
        server.stdin.flush()
    answer = None
    for line in server.stdout:
        reply = json.loads(line)
        if reply.get("id") == 2:
            answer = reply
            break
    server.stdin.close()
    server.wait(timeout=60)
    if answer is None:
        print(json.dumps({"error": "the server closed without answering the call"}))
        return 1
    if "error" in answer:
        print(json.dumps(answer["error"]))
        return 1
    result = answer["result"]
    body = result.get("structuredContent")
    if body is None:
        text = "".join(part.get("text", "") for part in result.get("content", []))
        try:
            body = json.loads(text)
        except json.JSONDecodeError:
            body = {"text": text}
    print(json.dumps(body))
    return 1 if result.get("isError") else 0


if __name__ == "__main__":
    sys.exit(main())
