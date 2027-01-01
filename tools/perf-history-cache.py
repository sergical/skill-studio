"""What reading session history costs an agent, on two builds.

    cargo build --workspace --all-features --bins
    python3 tools/perf-history-cache.py --base <old skill-studio> --change target/debug/skill-studio

Builds one temporary home with generated Claude Code transcripts and a desktop
history cache an older version wrote, as after an update before the app runs
again. Each run starts from that state and calls each MCP read twice, each in
its own `skill-studio mcp`, as two agent sessions do. Prints the median wall
time and bytes for the model and the whole response. `npx` calls and journal
events are 0 for a read.
"""
import argparse
import datetime
import importlib.util
import json
import os
from pathlib import Path
import statistics
import tempfile
import time

REPO = Path(__file__).resolve().parents[1]
_spec = importlib.util.spec_from_file_location("perf_flows", REPO / "tools/perf-flows.py")
pf = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(pf)

SKILLS = 20
TOOLS = {
    "overview": {}, "library": {}, "usage": {}, "skill": {"name": "skill-0"},
    "skills": {"status": "review_due", "fields": ["name", "review_date", "sessions"]},
}


def make_home(home, megabytes):
    for n in range(SKILLS):
        folder = home / f".agents/skills/skill-{n}"
        folder.mkdir(parents=True)
        (folder / "SKILL.md").write_text(f"---\nname: skill-{n}\ndescription: Skill {n}\n---\n\nBody.\n")
    (home / ".agents/review-dates.json").write_text(json.dumps({"dates": {"skill-0": "2020-01-01"}}))
    sessions = home / ".claude/projects/-work"
    sessions.mkdir(parents=True)
    now = datetime.datetime.now(datetime.timezone.utc)
    for n in range(megabytes):
        at = (now - datetime.timedelta(days=n % 28, hours=1)).isoformat().replace("+00:00", "Z")
        base = {"type": "assistant", "sessionId": f"s{n}", "timestamp": at, "cwd": "/work"}
        text = {**base, "message": {"content": [{"type": "text", "text": "word " * 400}]}}
        use = {**base, "message": {"content": [
            {"type": "tool_use", "name": "Skill", "input": {"skill": f"skill-{n % SKILLS}"}}]}}
        (sessions / f"s{n}.jsonl").write_text((json.dumps(text) + "\n") * 480 + json.dumps(use) + "\n")


def reset_caches(home):
    data = home / "Library/Application Support/com.skillstudio.app"
    if os.uname().sysname != "Darwin":
        data = home / ".local/share/com.skillstudio.app"
    data.mkdir(parents=True, exist_ok=True)
    (data / "cli-skill-uses.json").unlink(missing_ok=True)
    (data / "skill-uses.json").write_text(json.dumps({"reader_version": 1, "files": {}}))


def call(cli, env, tool):
    mcp = pf.Mcp(cli, env)
    args = TOOLS[tool]
    if tool == "skills":
        # Older builds needed a separate read for review dates and session counts.
        listed, _ = mcp.request("tools/list", {})
        if any(t["name"] == "review_due" for t in listed["tools"]):
            tool, args = "review_due", {}
    started = time.perf_counter()
    result, line = mcp.request("tools/call", {"name": tool, "arguments": args})
    elapsed = (time.perf_counter() - started) * 1000
    mcp.close()
    if result.get("isError"):
        raise SystemExit(f"{tool} failed: {line[:500]}")
    return elapsed, len(pf.model_view(result).encode()), len(line)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", type=Path, required=True)
    parser.add_argument("--change", type=Path, required=True)
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--megabytes", type=int, default=300)
    args = parser.parse_args()
    samples = {}
    with tempfile.TemporaryDirectory() as root:
        home = Path(root).resolve() / "home"
        make_home(home, args.megabytes)
        env = {"HOME": str(home), "PATH": os.environ["PATH"], "SKILL_STUDIO_TELEMETRY": "0",
               # `library` is listed only with this switch.
               "SKILL_STUDIO_MCP_DEV_TOOLS": "1"}
        for _ in range(args.runs):
            for build, cli in (("base", args.base.resolve()), ("change", args.change.resolve())):
                for tool in TOOLS:
                    reset_caches(home)
                    for session in ("first", "second"):
                        samples.setdefault((tool, session, build), []).append(call(cli, env, tool))
    print(f"{args.runs} runs, {args.megabytes} MB of history, load {os.getloadavg()[0]:.0f}")
    print("| MCP read | Session | base ms | change ms | base model B | change model B | base full B | change full B |")
    print("|---|---|--:|--:|--:|--:|--:|--:|")
    for tool in TOOLS:
        for session in ("first", "second"):
            row = [samples[tool, session, build] for build in ("base", "change")]
            values = [round(statistics.median(s[i] for s in side)) for i in range(3) for side in row]
            print(f"| `{tool}` | {session} | " + " | ".join(f"{v:,}" for v in values) + " |")


if __name__ == "__main__":
    main()
