#!/usr/bin/env python3
"""Replay a pi MCP Skills recording. Run with --check to verify the saved story."""

import argparse
import json
from pathlib import Path


def loads(records):
    pending = {}
    loaded = []
    for record in records:
        message = record.get("message", {})
        if message.get("role") == "assistant":
            for item in message.get("content", []):
                if item.get("type") != "toolCall" or item.get("name") != "mcp_skills":
                    continue
                args = item.get("arguments", {})
                if args.get("action") == "load" and args.get("server") and args.get("uri"):
                    pending[item["id"]] = (args["server"], args["uri"])
        if message.get("role") != "toolResult" or message.get("toolName") != "mcp_skills":
            continue
        expected = pending.pop(message.get("toolCallId"), None)
        details = message.get("details") or {}
        actual = (details.get("server"), details.get("uri"))
        if expected == actual and message.get("isError") is False and details.get("name"):
            loaded.append({"server": actual[0], "uri": actual[1], "name": details["name"]})
    return loaded


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("recording", type=Path)
    parser.add_argument("--check", action="store_true", help="verify the two turns of the fixture recording")
    args = parser.parse_args()
    records = [json.loads(line) for line in args.recording.read_text().splitlines() if line.strip()]
    output = loads(records)
    if args.check:
        browse = next((i for i, row in enumerate(records) if row.get("message", {}).get("role") == "toolResult"), None)
        approval = next((i for i, row in enumerate(records) if row.get("customType") == "mcp-ext:skill-approvals"), None)
        if browse is None or approval is None or browse >= approval:
            raise SystemExit("Expected a browse result followed by an approval")
        if loads(records[:approval + 1]):
            raise SystemExit("Browsing or approval alone counted as a load")
        if output != [{"server": "fixture", "uri": "catalog://fixture/served-check/SKILL.md", "name": "served-check"}]:
            raise SystemExit(f"Expected exactly one confirmed served-check load, got {output!r}")
    print(json.dumps(output))


if __name__ == "__main__":
    main()
