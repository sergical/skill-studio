"""One MCP tool call against `skill-studio mcp` over stdio.

Usage: mcp_call.py <run folder> <cli> <tool> <json arguments> [raw file]

Refuses a `project_path`, `project` or `path` argument outside the run
folder, so a call never reaches a real checkout. Sends initialize,
initialized and tools/call, waits up to TIMEOUT_S for the answer, prints the
result's structured content (or its text) as one JSON document, and exits 1
when the call is an error. Every failure still prints one JSON document.
When a raw file is given, the server's whole tools/call response line is
written there as received, without its newline: its size is the MCP answer
bytes the "Cost" checklist in AGENTS.md counts. control-skill-studio runs it
in the run's environment.
"""

import json
import os
import queue
import subprocess
import sys
import threading
import time

TIMEOUT_S = 300
PATH_KEYS = {"project_path", "project", "path"}


def inside(run: str, path: str) -> bool:
    run, path = os.path.realpath(run), os.path.realpath(path)
    return path == run or path.startswith(run + os.sep)


def outside_paths(run: str, value) -> list:
    """Every path-valued argument, at any depth, that resolves outside `run`."""
    found = []
    if isinstance(value, dict):
        for key, item in value.items():
            if key in PATH_KEYS and isinstance(item, str) and not inside(run, item):
                found.append(f"{key}={item}")
            else:
                found.extend(outside_paths(run, item))
    elif isinstance(value, list):
        for item in value:
            found.extend(outside_paths(run, item))
    return found


def fail(message: str) -> int:
    print(json.dumps({"error": message}))
    return 1


def main() -> int:
    run, cli, tool, raw = sys.argv[1:5]
    raw_file = sys.argv[5] if len(sys.argv) > 5 else None
    try:
        arguments = json.loads(raw)
    except json.JSONDecodeError as error:
        return fail(f"the tool arguments are not JSON: {error}")
    escaping = outside_paths(run, arguments)
    if escaping:
        return fail(f"refused: {', '.join(escaping)} is outside the run folder {run}")
    messages = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize",
         "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": {"name": "verify-skill-studio", "version": "0"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/call",
         "params": {"name": tool, "arguments": arguments}},
    ]
    try:
        # The older tools some recipes call are listed only with this switch.
        server = subprocess.Popen([cli, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  text=True, env={"SKILL_STUDIO_MCP_DEV_TOOLS": "1", **os.environ})
    except OSError as error:
        return fail(f"could not start {cli} mcp: {error}")
    replies: "queue.Queue[str | None]" = queue.Queue()

    def read() -> None:
        for line in server.stdout:
            replies.put(line)
        replies.put(None)

    threading.Thread(target=read, daemon=True).start()
    try:
        try:
            for message in messages:
                server.stdin.write(json.dumps(message) + "\n")
                server.stdin.flush()
        except BrokenPipeError:
            return fail(f"the server closed its input before the call was sent (exit {server.poll()})")
        deadline = time.monotonic() + TIMEOUT_S
        while True:
            left = deadline - time.monotonic()
            if left <= 0:
                return fail(f"no answer within {TIMEOUT_S} s")
            try:
                line = replies.get(timeout=left)
            except queue.Empty:
                return fail(f"no answer within {TIMEOUT_S} s")
            if line is None:
                return fail(f"the server closed its output without answering (exit {server.poll()})")
            try:
                reply = json.loads(line)
            except json.JSONDecodeError:
                return fail(f"the server wrote a line that is not JSON: {line[:200]}")
            if reply.get("id") == 2:
                if raw_file:
                    with open(raw_file, "w", encoding="utf-8", newline="") as out:
                        out.write(line.rstrip("\n"))
                break
    finally:
        if server.poll() is None:
            server.kill()
        server.wait()
    if "error" in reply:
        print(json.dumps(reply["error"]))
        return 1
    result = reply["result"]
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
