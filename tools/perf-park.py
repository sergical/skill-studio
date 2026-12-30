"""What parking and unparking many skills at once costs, through the built
CLI and one `skill-studio mcp` process, on one or two builds.

    cargo build --workspace --all-features --bins
    python3 tools/perf-park.py --cli base=/path/to/main/skill-studio \\
        --cli change=target/debug/skill-studio --out target/perf-park

Each sample starts from a new temporary home with the shape of a real one
(`tools/agent-bench/realistic_home.py`: 90 projects, 140 global skills) and
names `--size` skills of the shared folder in one call: an MCP preview
(`park` with `dry_run`), then MCP `park` and `unpark`, and CLI `park` and
`unpark` in a second home. `--global-only` removes the projects first. With
two builds the order alternates from run to run. The run stops when a call
runs `npx`, writes another number of history events than one per skill (none
for the preview), or leaves a skill where it was. See docs/perf/README.md.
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
        if server:
            result, raw = server.request("tools/call", {"name": tool, "arguments": arguments})
            answer = result.get("structuredContent") or json.loads(result["content"][0]["text"])
            failed = result.get("isError") or answer.get("failed") or answer.get("not_tried")
        else:
            done = subprocess.run([str(binary), tool, *arguments["skills"], "--json", "--home", str(home)],
                                  capture_output=True, env=env, check=False)
            raw = done.stdout
            answer = json.loads(raw)
            failed = answer.get("status") != "ok" or answer["data"].get("failure")
        elapsed = (time.perf_counter() - start) * 1000
        if failed:
            sys.exit(f"{surface} {step} failed: {json.dumps(answer)[:1200]}")
        row = {"ms": round(elapsed, 1), "npx_calls": len([l for l in log.read_text().splitlines() if l.strip()]),
               "journal_events": flows.journal_rows(home) - before, "answer_bytes": len(raw)}
        if row["npx_calls"] or row["journal_events"] != events:
            sys.exit(f"{surface} {step}: expected no npx call and {events} events, got {row}")
        rows[f"{surface}.{step}"] = row
        return answer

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
        call("park", "park", {"skills": names}, size)
        parked(True)
        call("unpark", "unpark", {"skills": names}, size)
        parked(False)
    finally:
        if server:
            server.close()
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cli", action="append", required=True, metavar="LABEL=PATH",
                        help="a built skill-studio; give it twice to compare two builds")
    parser.add_argument("--out", type=Path, required=True, help="folder for park.json and park.md")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--size", type=int, default=100, help="skills per call")
    parser.add_argument("--global-only", action="store_true", help="a home without projects")
    args = parser.parse_args()
    builds = [(label, Path(path).resolve()) for label, path in (item.split("=", 1) for item in args.cli)]
    samples = {label: [] for label, _ in builds}
    with tempfile.TemporaryDirectory(prefix="ss-park-", dir="/tmp") as tmp:
        root = Path(tmp).resolve()
        pw.npx_wrapper(root / "bin", root / "npx.log")
        for index in range(args.runs):
            for label, binary in (builds[::-1] if index % 2 else builds):
                rows = {}
                for surface in ("mcp", "cli"):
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
