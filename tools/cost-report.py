#!/usr/bin/env python3
"""Weekly cost report: what each flow costs now, what rose since last week,
and the one thing to make cheaper next.

Usage:
  tools/cost-report.py --flows flows.json [--flows-before flows.json]
                       [--ui ui.json] [--ui-before ui.json]
                       [--flows-before-run <url>] [--ui-before-run <url>]
                       [--out report.md]

Reads the results of tools/perf-flows.py (CLI and MCP cleanup flows) and of
`pnpm --filter skill-studio run perf:ui` (desktop interactions). Every
increase since the earlier results is listed. The pick is the largest
deterministic increase (process calls, journal events, answer bytes), else
the largest timing increase past NOISE_PCT, else the largest MCP answer,
because answer bytes are what an agent pays for on every call. A shared
runner moves timings by tens of percent between runs, so a smaller timing
increase is listed but not picked. Without earlier results the report says
it is the first one: its numbers are the baseline.
"""

import argparse
import json
from pathlib import Path

NOISE_PCT = 20
TOP = 5


def load(path):
    return json.loads(Path(path).read_text()) if path and Path(path).exists() else None


def platform_key(machine):
    if isinstance(machine, str):
        # Native runner: "<OS> <kernel release> <architecture>".
        parts = machine.split()
        return (parts[0], parts[-1]) if len(parts) >= 2 else None
    if isinstance(machine, dict) and machine.get("os") and machine.get("cpu"):
        # Desktop runner stores the CPU, cores and RAM separately from the kernel.
        return (machine["os"].split()[0], machine["cpu"], machine.get("cores"), machine.get("memoryGb"))
    return None


def flow_rises(now, before, compare_time=True):
    """(fixed, pct, line) for each flow metric that rose. fixed is True for a
    metric that does not vary between runs."""
    rises = []
    for metric, value in now["deterministic"].items():
        was = before["deterministic"].get(metric)
        if was is not None and value > was:
            pct = (value - was) / was * 100 if was else 100.0
            rises.append((True, pct, f"`{metric}` {was:,} → {value:,} ({pct:+.0f}%)"))
    if not compare_time:
        return rises
    for step, timing in now["timings"].items():
        was = before["timings"].get(step)
        if was and was["median_ms"] and timing["median_ms"] > was["median_ms"]:
            pct = (timing["median_ms"] - was["median_ms"]) / was["median_ms"] * 100
            rises.append((False, pct, f"`{step}` median {was['median_ms']:,.0f} → "
                                      f"{timing['median_ms']:,.0f} ms ({pct:+.0f}%)"))
    return rises


def ui_rows(ui):
    for browser, data in ui["browsers"].items():
        for name, row in data["interactions"].items():
            yield browser, name, row["ms"]["median"]


def ui_rises(now, before):
    was = {(b, n): ms for b, n, ms in ui_rows(before)}
    rises = []
    for browser, name, ms in ui_rows(now):
        old = was.get((browser, name))
        if old and ms > old:
            pct = (ms - old) / old * 100
            rises.append((False, pct, f"desktop `{name}` ({browser}) median {old:,.0f} → "
                                      f"{ms:,.0f} ms ({pct:+.0f}%)"))
    return rises


def report(flows, flows_before, ui, ui_before, flows_run=None, ui_run=None):
    lines = ["# Weekly cost report", ""]
    det = flows["deterministic"]
    answers = sorted(((v, m.rsplit(".", 1)[0]) for m, v in det.items()
                      if m.endswith(".answer_bytes")), reverse=True)
    rises = []
    skipped = []
    if flows_before:
        platform = platform_key(flows.get("machine"))
        same_machine = platform is not None and platform == platform_key(flows_before.get("machine"))
        rises += flow_rises(flows, flows_before, compare_time=same_machine)
        if not same_machine:
            skipped.append("CLI/MCP")
    if ui and ui_before:
        platform = platform_key(ui.get("machine"))
        if platform is not None and platform == platform_key(ui_before.get("machine")):
            rises += ui_rises(ui, ui_before)
        else:
            skipped.append("desktop")
    rises.sort(key=lambda r: (r[0], r[1]), reverse=True)
    picks = [r for r in rises if r[0] or r[1] > NOISE_PCT]
    first = not (flows_before or ui_before)

    if picks:
        pick = f"Bring back down: {picks[0][2]}."
    else:
        mcp = [(v, s) for v, s in answers if s.startswith("mcp.")]
        size, step = mcp[0] if mcp else answers[0]
        why = ("This is the first report, so its numbers are the baseline." if first else
               f"No process call, journal event or answer size rose, and no comparable timing rose past "
               f"+{NOISE_PCT}%.")
        pick = (f"{why} Make `{step}` cheaper: its answer is {size:,} bytes "
                f"(~{size // 4:,} tokens), the largest an agent receives in these flows.")
    lines += ["## Pick for this week", "", pick, ""]

    lines += ["## Rose since the earlier run", ""]
    if first:
        lines += ["No earlier run to compare with: this run is the baseline.", ""]
    else:
        # A run is cited only for results that both weeks have.
        flows_run = flows_run if flows_before else None
        ui_run = ui_run if ui and ui_before else None
        if flows_run and ui_run and flows_run != ui_run:
            lines += [f"CLI and MCP compared with {flows_run}; desktop compared with {ui_run}.", ""]
        elif flows_run or ui_run:
            lines += [f"Compared with {flows_run or ui_run}.", ""]
        if skipped:
            lines += [f"Timing comparison omitted for {' and '.join(skipped)} because the machine "
                      "descriptions differ or are missing. The tables below give the current medians.", ""]
        if rises:
            lines += [f"- {text}{'' if fixed or pct > NOISE_PCT else ' (within timing noise)'}"
                      for fixed, pct, text in rises] + [""]
        else:
            lines += ["Nothing rose among the comparable metrics.", ""]

    lines += ["## Largest answers (bytes; tokens ≈ bytes / 4)", "",
              "| Step | Bytes | Tokens (estimate) |", "| --- | --: | --: |"]
    lines += [f"| {s} | {v:,} | ~{v // 4:,} |" for v, s in answers[:TOP]] + [""]

    slow = sorted(((t["median_ms"], s) for s, t in flows["timings"].items()), reverse=True)
    lines += ["## Slowest CLI and MCP steps (median)", "", "| Step | Median |", "| --- | --: |"]
    lines += [f"| {s} | {ms:,.0f} ms |" for ms, s in slow[:TOP]] + [""]

    if ui:
        lines += ["## Slowest desktop interactions (median)", "",
                  "| Interaction | Browser | Median |", "| --- | --- | --: |"]
        rows = sorted(((ms, n, b) for b, n, ms in ui_rows(ui)), reverse=True)
        lines += [f"| {n} | {b} | {ms:,.0f} ms |" for ms, n, b in rows[:TOP]] + [""]
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--flows", required=True)
    parser.add_argument("--flows-before")
    parser.add_argument("--ui")
    parser.add_argument("--ui-before")
    parser.add_argument("--flows-before-run", help="URL of the run --flows-before came from")
    parser.add_argument("--ui-before-run", help="URL of the run --ui-before came from")
    parser.add_argument("--out")
    args = parser.parse_args()
    text = report(load(args.flows), load(args.flows_before), load(args.ui), load(args.ui_before),
                  args.flows_before_run, args.ui_before_run)
    if args.out:
        Path(args.out).write_text(text)
    print(text)


if __name__ == "__main__":
    main()
