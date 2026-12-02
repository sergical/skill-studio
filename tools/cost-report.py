#!/usr/bin/env python3
"""Weekly cost report: what each flow costs now, what rose since last week,
and the one thing to make cheaper next.

Usage:
  tools/cost-report.py --flows flows.json [--flows-before flows.json]
                       [--ui ui.json] [--ui-before ui.json] [--out report.md]

Reads the results of tools/perf-flows.py (CLI and MCP cleanup flows) and of
`pnpm --filter skill-studio run perf:ui` (desktop interactions). The pick is
the metric that rose the most since the earlier results; when nothing rose,
the largest MCP answer, because answer bytes are what an agent pays for on
every call. Timings count as risen only past RISE_PCT, because a shared
runner moves them by tens of percent between runs.
"""

import argparse
import json
from pathlib import Path

RISE_PCT = 20
TOP = 5


def load(path):
    return json.loads(Path(path).read_text()) if path and Path(path).exists() else None


def flow_rises(now, before):
    """(score, line) for each flow metric that rose; score is the rise in percent."""
    rises = []
    for metric, value in now["deterministic"].items():
        was = before["deterministic"].get(metric)
        if was is not None and value > was:
            pct = (value - was) / was * 100 if was else 100.0
            rises.append((pct, f"`{metric}` {was:,} → {value:,} ({pct:+.0f}%)"))
    for step, timing in now["timings"].items():
        was = before["timings"].get(step)
        if was and was["median_ms"]:
            pct = (timing["median_ms"] - was["median_ms"]) / was["median_ms"] * 100
            if pct > RISE_PCT:
                rises.append((pct, f"`{step}` median {was['median_ms']:,.0f} → "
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
        if old:
            pct = (ms - old) / old * 100
            if pct > RISE_PCT:
                rises.append((pct, f"desktop `{name}` ({browser}) median {old:,.0f} → "
                                   f"{ms:,.0f} ms ({pct:+.0f}%)"))
    return rises


def report(flows, flows_before, ui, ui_before):
    lines = ["# Weekly cost report", ""]
    det = flows["deterministic"]
    answers = sorted(((v, m.rsplit(".", 1)[0]) for m, v in det.items()
                      if m.endswith(".answer_bytes")), reverse=True)
    rises = []
    if flows_before:
        rises += flow_rises(flows, flows_before)
    if ui and ui_before:
        rises += ui_rises(ui, ui_before)
    rises.sort(reverse=True)

    if rises:
        pick = f"Bring back down: {rises[0][1]}."
    else:
        mcp = [(v, s) for v, s in answers if s.startswith("mcp.")]
        size, step = mcp[0] if mcp else answers[0]
        pick = (f"Nothing rose. Make `{step}` cheaper: its answer is {size:,} bytes "
                f"(~{size // 4:,} tokens), the largest an agent receives in these flows.")
    lines += ["## Pick for this week", "", pick, ""]

    lines += ["## Rose since the earlier run", ""]
    if not (flows_before or ui_before):
        lines += ["No earlier results to compare with.", ""]
    elif rises:
        lines += [f"- {text}" for _, text in rises] + [""]
    else:
        lines += [f"Nothing. Timings count only past +{RISE_PCT}%.", ""]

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
    parser.add_argument("--out")
    args = parser.parse_args()
    text = report(load(args.flows), load(args.flows_before), load(args.ui), load(args.ui_before))
    if args.out:
        Path(args.out).write_text(text)
    print(text)


if __name__ == "__main__":
    main()
