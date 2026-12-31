"""What parking and unparking many skills at once costs, through the built
CLI and one `skill-studio mcp` process, on one or two builds.

    cargo build --workspace --all-features --bins
    python3 tools/perf-park.py --cli base=/path/to/main/skill-studio \\
        --cli change=target/debug/skill-studio --out target/perf-park

Each sample starts from a new temporary home with the shape of a real one
(`tools/agent-bench/realistic_home.py`: 90 projects, 140 global skills) and
names `--size` skills of the shared folder in one call: an MCP preview
(`park` with `dry_run`), then Park and Turn on and their Undo, also through
the CLI in a second home. `--global-only` removes the projects first. With
two builds the order alternates from run to run. The run stops when a call
runs `npx`, writes another number of history events than one per skill (none
for the preview), or leaves a skill where it was. See docs/perf/README.md.

`--desktop LABEL=PATH` times what the app's bulk Park and bulk Turn on run
instead, through the desktop crate's `perf_snapshot` example:

    cargo build --workspace --all-features --example perf_snapshot
    python3 tools/perf-park.py --desktop change=target/debug/examples/perf_snapshot \
        --size 10 --out target/perf-park
"""
import argparse
import datetime
import importlib.util
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

_spec = importlib.util.spec_from_file_location("flows", Path(__file__).with_name("perf-flows.py"))
flows = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(flows)
pw = flows.pw


def sample(binary, root, surface, size, global_only):
    """One new home, and the timed calls of one surface on it."""
    home = root / "home"
    if home.exists():
        shutil.rmtree(home)
    truth = flows.realistic_home.build(home, datetime.datetime.now(datetime.timezone.utc))
    names = sorted(set(truth["universal"]) - set(truth["broken"]) - set(truth["duplicates"]))[:size]
    if len(names) != size:
        sys.exit(f"the home has only {len(names)} skills to park")
    if global_only:
        for folder in ("src", ".claude/projects", ".codex/sessions"):
            shutil.rmtree(home / folder)
    log = root / "npx.log"
    env = pw.clean_env(home)
    env.update(PATH=f"{root / 'bin'}{os.pathsep}{env['PATH']}", SKILL_STUDIO_TELEMETRY="0",
               SKILL_STUDIO_HOME=str(home))
    server = flows.Mcp(binary, env) if surface == "mcp" else None
    rows = {}

    def call(step, tool, arguments, events):
        log.write_text("")
        before = flows.journal_rows(home)
        start = time.perf_counter()
        if surface == "desktop":
            targets = arguments["handle"] if tool == "undo" else names
            done = subprocess.run([str(binary), "bulk-park", str(home / ".skill-studio"), tool],
                                  input="\n".join(targets), capture_output=True, text=True,
                                  env={**env, "SKILL_STUDIO_FIXTURE": str(home)}, check=False)
            if done.returncode:
                sys.exit(f"desktop {tool} failed: {done.stderr[-1200:]}")
            answer = json.loads(done.stdout.splitlines()[-1])[tool]
            failed = len(answer["results"]) != size or any(r["error"] for r in answer["results"])
            elapsed, length = answer["ms"], answer["answer_bytes"]
        elif server:
            result, raw = server.request("tools/call", {"name": tool, "arguments": arguments})
            answer = result.get("structuredContent") or json.loads(result["content"][0]["text"])
            failed = result.get("isError") or answer.get("failed") or answer.get("not_tried")
        else:
            targets = [arguments["handle"]] if tool == "undo" else names
            done = subprocess.run([str(binary), tool, *targets, "--json", "--home", str(home)],
                                  capture_output=True, env=env, check=False)
            raw = done.stdout
            answer = json.loads(raw)
            failed = done.returncode or (answer.get("data") or {}).get("failure")
        if surface != "desktop":
            elapsed, length = (time.perf_counter() - start) * 1000, len(raw)
        if failed:
            sys.exit(f"{surface} {step} failed: {json.dumps(answer)[:1200]}")
        row = {"ms": round(elapsed, 1), "npx_calls": len([l for l in log.read_text().splitlines() if l.strip()]),
               "journal_events": flows.journal_rows(home) - before, "answer_bytes": length}
        if row["npx_calls"] or row["journal_events"] != events:
            sys.exit(f"{surface} {step}: expected no npx call and {events} events, got {row}")
        if step:
            rows[f"{surface}.{step}"] = row
        return answer

    def undo(step, answer):
        if server:
            handle = answer["undo"]
        elif surface == "desktop":
            handle = [r["event_id"] for r in answer["results"]]
        elif "undo" in answer:
            handle = answer["undo"]
        else:
            data = answer["data"]
            handle = (data["items"][0] if "items" in data else data)["event_id"]
        call(step, "undo", {"handle": handle}, size)

    def files():
        # Include the exact target of each link, even a broken or relative one.
        return {p: os.readlink(p) if p.is_symlink() else p.read_bytes()
                for root in (".agents", ".claude/skills", ".codex/skills", "src")
                for p in (home / root).rglob("*") if p.is_symlink() or p.is_file()}

    def parked(expected):
        for name in names:
            if (home / ".agents/skills" / name / "SKILL.md").is_file() == expected \
                    or (home / ".agents/skills-parked/universal" / name / "SKILL.md").is_file() != expected:
                sys.exit(f"{name} is {'not ' if expected else 'still '}parked")

    try:
        if server:
            preview = call("preview", "park", {"skills": names, "dry_run": True}, 0)
            if not preview.get("dry_run") or preview.get("changed_total", len(preview["changed"])) != size:
                sys.exit(f"the preview did not list {size} skills: {json.dumps(preview)[:1200]}")
            parked(False)
        live = files()
        park = call("park", "park", {"skills": names}, size)
        parked(True)
        undo("undo_park", park)
        if files() != live:
            sys.exit(f"{surface} Undo of Park changed files or links")
        # Park again to set up the independent Turn on round trip.
        call(None, "park", {"skills": names}, size)
        parked(True)
        off = files()
        unpark = call("unpark", "unpark", {"skills": names}, size)
        parked(False)
        undo("undo_unpark", unpark)
        if files() != off:
            sys.exit(f"{surface} Undo of Turn on changed files or links")
    finally:
        if server:
            server.close()
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cli", action="append", default=[], metavar="LABEL=PATH",
                        help="a built skill-studio; give it twice to compare two builds")
    parser.add_argument("--desktop", action="append", default=[], metavar="LABEL=PATH",
                        help="a built perf_snapshot example, in place of --cli")
    parser.add_argument("--out", type=Path, required=True, help="folder for park.json and park.md")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--size", type=int, default=100, help="skills per call")
    parser.add_argument("--global-only", action="store_true", help="a home without projects")
    args = parser.parse_args()
    if bool(args.cli) == bool(args.desktop):
        parser.error("give --cli or --desktop")
    surfaces = ("mcp", "cli") if args.cli else ("desktop",)
    builds = [(label, Path(path).resolve())
              for label, path in (item.split("=", 1) for item in args.cli + args.desktop)]
    samples = {label: [] for label, _ in builds}
    with tempfile.TemporaryDirectory(prefix="ss-park-", dir="/tmp") as tmp:
        root = Path(tmp).resolve()
        pw.npx_wrapper(root / "bin", root / "npx.log")
        for index in range(args.runs):
            for label, binary in (builds[::-1] if index % 2 else builds):
                rows = {}
                for surface in surfaces:
                    rows.update(sample(binary, root, surface, args.size, args.global_only))
                samples[label].append(rows)
                print(f"run {index + 1}/{args.runs} {label}: "
                      + ", ".join(f"{step} {row['ms']:.0f} ms" for step, row in rows.items()),
                      file=sys.stderr, flush=True)
    steps = list(samples[builds[0][0]][0])
    summary = {label: {step: {"median_ms": round(statistics.median(run[step]["ms"] for run in runs), 1),
                              "ms": [run[step]["ms"] for run in runs],
                              **{key: sorted({run[step][key] for run in runs})
                                 for key in ("npx_calls", "journal_events", "answer_bytes")}}
                       for step in steps}
               for label, runs in samples.items()}
    title = f"{args.size} skills, {'no projects' if args.global_only else '90 projects'}, {args.runs} runs, medians"
    lines = [f"| {title} | " + " | ".join(f"{label} ms" for label, _ in builds) + " | events | answer bytes |",
             "| --- |" + " ---: |" * (len(builds) + 2)]
    for step in steps:
        cells = [f"{summary[label][step]['median_ms']:,.0f}" for label, _ in builds]
        events = " / ".join(str(summary[label][step]["journal_events"][0]) for label, _ in builds)
        size = " / ".join(",".join(f"{n:,}" for n in summary[label][step]["answer_bytes"]) for label, _ in builds)
        lines.append(f"| {step} | " + " | ".join(cells) + f" | {events} | {size} |")
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "park.json").write_text(json.dumps({"size": args.size, "global_only": args.global_only,
                                                    "builds": summary}, indent=2) + "\n")
    (args.out / "park.md").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))


if __name__ == "__main__":
    main()
