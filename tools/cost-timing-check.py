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
docs/perf/timing-thresholds.json. Exit 1 when a step fails, or when this run
has no timings for a group (a measuring job failed). No main run yet passes.

Re-tune the thresholds:
  tools/cost-timing-check.py tune <dir> [<dir> ...]

Orders the runs by run id and compares each with the median of the 5 pushes
to main before it (`--main` names them), as `check` judges a pull request,
and prints the smallest pair per group (ratio in steps of 0.25, floor in steps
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


def tune(runs, main=None, window=5):
    """{group: {ratio, floor_ms}}: the smallest pair no run fails, plus one step each.

    `runs` and `main` are (run id, timings) pairs. Each run is compared, per
    group, with the median of the up to `window` main runs before it that
    measured that group, as `check` judges a pull request against the last
    pushes to main. `main` defaults to `runs`. Raises ValueError when a group
    has no comparable pair."""
    main = sorted(runs if main is None else main)
    pairs = {group: [] for group in GROUPS}
    for run_id, run in sorted(runs):
        for group in GROUPS:
            earlier = [t for i, t in main if i < run_id and any(k[0] == group for k in t)]
            before = baseline(earlier[-window:])
            for key, ms in run.items():
                was = before.get(key) if key[0] == group else None
                if was:
                    pairs[group].append((ms / was, ms - was))
    empty = [group for group, seen in pairs.items() if not seen]
    if empty:
        raise ValueError(f"no run could be compared with an earlier one for: {', '.join(empty)}")
    result = {}
    for group, seen in pairs.items():
        steps = sorted(ms for key, ms in baseline([t for _, t in runs]).items() if key[0] == group)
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
                         "compared": len(seen), "worst_ratio": round(max(r for r, _ in seen), 2),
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
    tune_cmd.add_argument("runs", nargs="+",
                          help="run folders named by their numeric run id: every run to judge")
    tune_cmd.add_argument("--main", nargs="+",
                          help="the folders among them that are pushes to main, the only runs "
                               "the gate compares with (default: all)")
    args = parser.parse_args()

    if args.command == "tune":
        def load(folders):
            loaded = ((int("".join(filter(str.isdigit, Path(d).name)) or 0), timings(d))
                      for d in folders)
            return [(run_id, t) for run_id, t in loaded if t]
        try:
            print(json.dumps(tune(load(args.runs), load(args.main) if args.main else None),
                             indent=2))
        except ValueError as error:
            print(f"Cannot tune: {error}.", file=sys.stderr)
            return 2
        return 0

    thresholds = {group: limit for group, limit in json.loads(args.thresholds.read_text()).items()
                  if group in GROUPS}
    now = timings(args.now)
    # This PR's own results must be complete: a measurement that failed would
    # otherwise pass the gate by having nothing to compare.
    missing = [group for group in GROUPS if not any(key[0] == group for key in now)]
    if missing:
        print(f"Timing gate: this run measured nothing for {', '.join(missing)}; "
              "a measuring job failed.")
        return 1
    main_runs = [r for r in (timings(d) for d in args.main) if r]
    if not main_runs:
        print("Timing gate: no main run has results yet, so nothing to compare (a first run).")
        return 0
    main = baseline(main_runs)
    failed = failures(now, main, thresholds)
    limits = ", ".join(f"{g} ≥ {t['ratio']}× and ≥ +{t['floor_ms']} ms"
                       for g, t in thresholds.items())
    print(f"Timing gate against the median of {len(main_runs)} main runs ({limits}):")
    for group in GROUPS:
        steps = [key for key in now if key[0] == group]
        unmatched = sorted(step for g, step in steps if (g, step) not in main)
        print(f"- {group}: {len(steps) - len(unmatched)} of {len(steps)} steps compared"
              + (f"; new or renamed, not judged: {', '.join(unmatched)}" if unmatched else ""))
    if not failed:
        print("No step is past its limit.")
        return 0
    print("| Step | Main | Now | Change |\n| --- | --: | --: | --: |")
    for ratio, group, step, was, ms in failed:
        print(f"| {step} ({group}) | {was:,.0f} ms | {ms:,.0f} ms | {ratio:.2f}× |")
    return 1


if __name__ == "__main__":
    sys.exit(main())
