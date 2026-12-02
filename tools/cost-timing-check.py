#!/usr/bin/env python3
"""Timing gate for the Cost workflow, and the rule that sets its thresholds.

Check a pull request against main:
  tools/cost-timing-check.py check --now <dir> --main <dir> [<dir> ...]

Each <dir> holds a run's results: cost-flows/flows.json (tools/perf-flows.py)
and cost-ui/ui.json (perf:ui); a missing file is skipped. A step's time on
main is the median of its medians across the main runs given, so one slow
main run does not make a pull request look fast or slow. A step fails only
when its median is at least `ratio` times main AND at least `floor_ms`
slower, with the pair for its group (cli_mcp or desktop) from
docs/perf/timing-thresholds.json. Exit 1 when a step fails.

Re-tune the thresholds:
  tools/cost-timing-check.py tune <dir> [<dir> ...]

Compares each run with the median of all the others, as `check` would, and
prints the smallest pair per group (ratio in steps of 0.25, floor in steps
of 50 ms) under which no run fails, plus one step of each as margin. Run it
over the last 30 runs whenever the gate fails a change that did not touch a
flow, or the runner image changes, and commit the printed thresholds.
"""

import argparse
import json
import statistics
import sys
from pathlib import Path

THRESHOLDS = Path(__file__).resolve().parent.parent / "docs/perf/timing-thresholds.json"
RATIO_STEP = 0.25
FLOOR_STEP = 50
GROUPS = ("cli_mcp", "desktop")


def timings(run_dir):
    """{(group, step): median ms} for one run folder."""
    found = {}
    flows = Path(run_dir) / "cost-flows/flows.json"
    if flows.exists():
        for step, t in json.loads(flows.read_text())["timings"].items():
            if t.get("median_ms"):
                found[("cli_mcp", step)] = t["median_ms"]
    ui = Path(run_dir) / "cost-ui/ui.json"
    if ui.exists():
        for browser, data in json.loads(ui.read_text())["browsers"].items():
            for name, row in data["interactions"].items():
                if row["ms"]["median"]:
                    found[("desktop", f"{browser}:{name}")] = row["ms"]["median"]
    return found


def baseline(runs):
    """Median across runs of each step's median."""
    values = {}
    for run in runs:
        for key, ms in run.items():
            values.setdefault(key, []).append(ms)
    return {key: statistics.median(ms) for key, ms in values.items()}


def failures(now, main, thresholds):
    """Steps of `now` past both limits of their group, slowest first."""
    out = []
    for (group, step), ms in now.items():
        was = main.get((group, step))
        if not was:
            continue
        limit = thresholds[group]
        if ms >= was * limit["ratio"] and ms - was >= limit["floor_ms"]:
            out.append((ms / was, group, step, was, ms))
    return sorted(out, reverse=True)


def tune(runs):
    """{group: {ratio, floor_ms}}: the smallest pair no run fails, plus one step each."""
    pairs = {}
    for i, run in enumerate(runs):
        others = baseline(runs[:i] + runs[i + 1:])
        for (group, _), ms in run.items():
            was = others.get((group, _))
            if was:
                pairs.setdefault(group, []).append((ms / was, ms - was))
    result = {}
    for group, seen in pairs.items():
        steps = sorted(ms for key, ms in baseline(runs).items() if key[0] == group)
        best = None
        for floor in range(FLOOR_STEP, 5001, FLOOR_STEP):
            # The smallest ratio step that clears every pair at or above this floor.
            worst = max([r for r, d in seen if d >= floor], default=1.0)
            ratio = RATIO_STEP * (int(worst / RATIO_STEP) + 1)
            # The slowdown a typical step needs before it fails: keep it smallest.
            caught = statistics.median(max((ratio - 1) * ms, floor) for ms in steps)
            if best is None or caught < best[0]:
                best = (caught, ratio, floor)
        _, ratio, floor = best
        result[group] = {"ratio": ratio + RATIO_STEP, "floor_ms": floor + FLOOR_STEP,
                         "runs": len(runs), "worst_ratio": round(max(r for r, _ in seen), 2),
                         "worst_delta_ms": round(max(d for _, d in seen))}
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    check = sub.add_parser("check")
    check.add_argument("--now", required=True)
    check.add_argument("--main", nargs="+", required=True)
    check.add_argument("--thresholds", type=Path, default=THRESHOLDS)
    tune_cmd = sub.add_parser("tune")
    tune_cmd.add_argument("runs", nargs="+")
    args = parser.parse_args()

    if args.command == "tune":
        runs = [timings(d) for d in args.runs]
        print(json.dumps(tune([r for r in runs if r]), indent=2))
        return 0

    thresholds = {group: limit for group, limit in json.loads(args.thresholds.read_text()).items()
                  if group in GROUPS}
    now = timings(args.now)
    main_runs = [r for r in (timings(d) for d in args.main) if r]
    if not now or not main_runs:
        print("Timing gate: nothing to compare (no results now, or no main run yet).")
        return 0
    failed = failures(now, baseline(main_runs), thresholds)
    limits = ", ".join(f"{g} ≥ {t['ratio']}× and ≥ +{t['floor_ms']} ms"
                       for g, t in thresholds.items())
    print(f"Timing gate against the median of {len(main_runs)} main runs ({limits}):")
    if not failed:
        print("no step is past its limit.")
        return 0
    print("| Step | Main | Now | Change |\n| --- | --: | --: | --: |")
    for ratio, group, step, was, ms in failed:
        print(f"| {step} ({group}) | {was:,.0f} ms | {ms:,.0f} ms | {ratio:.2f}× |")
    return 1


if __name__ == "__main__":
    sys.exit(main())
