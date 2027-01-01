#!/usr/bin/env python3
"""Weekly cost report: what each flow costs now, what rose since last week,
and the one thing to make cheaper next.

Usage:
  tools/cost-report.py --flows flows.json [--flows-before flows.json]
                       [--ui ui.json] [--ui-before ui.json]
                       [--flows-before-run <url>] [--ui-before-run <url>]
                       [--out report.md] [--issue-title title.txt]

Reads the results of tools/perf-flows.py (CLI and MCP cleanup flows) and of
`pnpm --filter skill-studio run perf:ui` (desktop interactions). Every
increase since the earlier results is listed. The pick is the largest
deterministic increase (process calls, journal events, answer and model
bytes, tool count, connect bytes), else the largest timing increase past
NOISE_PCT, else the largest thing an agent reads over MCP: the model bytes
of one answer, or the tool definitions and instructions it reads at
connect, whichever is larger. Model bytes are what Claude Code, VS Code and
Codex direct calls give the model (`structuredContent`). A shared runner
moves timings by tens of percent between runs, so a smaller timing increase
is listed but not picked. Without earlier results the report says it is the
first one: its numbers are the baseline.

`--issue-title` writes the title of the issue this week needs, or an empty
file: see `issue_title`.
"""

import argparse
import json
from pathlib import Path

THRESHOLDS = Path(__file__).resolve().parent.parent / "docs/perf/timing-thresholds.json"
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


def past_timing_limit(group, was, ms):
    """Whether a timing rose past the limits the timing gate uses, which are
    tuned so that a shared runner's noise stays under them."""
    limit = json.loads(THRESHOLDS.read_text())[group]
    return ms >= was * limit["ratio"] and ms - was >= limit["floor_ms"]


def flow_rises(now, before, compare_time=True):
    """(fixed, pct, line, pickable, needs_issue) for each flow metric that
    rose. fixed is True for a metric that does not vary between runs. The
    whole MCP answer is listed but not picked when its step has model bytes:
    the pick follows what the model reads."""
    rises = []
    det = now["deterministic"]
    for metric, value in det.items():
        was = before["deterministic"].get(metric)
        if was is not None and value > was:
            pct = (value - was) / was * 100 if was else 100.0
            step = metric.rsplit(".", 1)[0]
            pickable = not (metric.endswith(".answer_bytes") and f"{step}.model_bytes" in det)
            rises.append((True, pct, f"`{metric}` {was:,} → {value:,} ({pct:+.0f}%)", pickable,
                          pickable and pct > NOISE_PCT))
    if not compare_time:
        return rises
    for step, timing in now["timings"].items():
        was = before["timings"].get(step)
        if was and was["median_ms"] and timing["median_ms"] > was["median_ms"]:
            pct = (timing["median_ms"] - was["median_ms"]) / was["median_ms"] * 100
            rises.append((False, pct, f"`{step}` median {was['median_ms']:,.0f} → "
                                      f"{timing['median_ms']:,.0f} ms ({pct:+.0f}%)", True,
                          past_timing_limit("cli_mcp", was["median_ms"], timing["median_ms"])))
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
                                      f"{ms:,.0f} ms ({pct:+.0f}%)", True,
                          past_timing_limit("desktop", old, ms)))
    return rises


def answers(det):
    """(model bytes, step, whole answer bytes) per step, largest first. The
    model reads the CLI's stdout whole; results from before model bytes
    were measured count the whole answer."""
    rows = []
    for metric, whole in det.items():
        if metric.endswith(".answer_bytes"):
            step = metric.rsplit(".", 1)[0]
            rows.append((det.get(f"{step}.model_bytes", whole), step, whole))
    return sorted(rows, reverse=True)


def connect_bytes(det):
    """What an agent reads before its first call: tool definitions and
    server instructions, or None for results from before they were measured."""
    if "mcp.connect.tools_list_bytes" not in det:
        return None
    return det["mcp.connect.tools_list_bytes"] + det.get("mcp.connect.instructions_bytes", 0)


def fixture_changed(flows, flows_before):
    return bool(flows_before) and (not flows.get("fixture_version")
        or flows["fixture_version"] != flows_before.get("fixture_version"))


def comparable_rises(flows, flows_before, ui, ui_before):
    """(rises, largest first; the groups whose timings cannot be compared)."""
    rises = []
    skipped = []
    if fixture_changed(flows, flows_before):
        flows_before = None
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
    return sorted(rises, key=lambda r: (r[0], r[1]), reverse=True), skipped


def issue_title(rises):
    """The title of the issue this week needs, or "" when it needs none: a
    size or a count rose past NOISE_PCT, or a timing past the timing gate's
    limits. It names the largest rise."""
    past = [text for _, _, text, _, needs_issue in rises if needs_issue]
    if not past:
        return ""
    more = f", and {len(past) - 1} more" if len(past) > 1 else ""
    return f"Cost rose: {past[0].replace('`', '')}{more}"


def report(flows, flows_before, ui, ui_before, flows_run=None, ui_run=None):
    lines = ["# Weekly cost report", ""]
    det = flows["deterministic"]
    sizes = answers(det)
    rises, skipped = comparable_rises(flows, flows_before, ui, ui_before)
    different_fixture = fixture_changed(flows, flows_before)
    if different_fixture:
        lines += ["CLI/MCP costs start a new baseline because the fixture versions differ or are missing.", ""]
        flows_before = None
    picks = [r for r in rises if r[3] and (r[0] or r[1] > NOISE_PCT)]
    first = not (flows_before or (ui and ui_before))

    if picks:
        pick = f"Bring back down: {picks[0][2]}."
    else:
        mcp = [(v, s) for v, s, _ in sizes if s.startswith("mcp.")]
        size, step = mcp[0] if mcp else sizes[0][:2]
        why = ("These costs are the new baseline." if different_fixture and first else
               "This is the first report, so its numbers are the baseline." if first else
               f"No comparable process call, journal event or model-read size rose, and no comparable timing rose past "
               f"+{NOISE_PCT}%.")
        connect = connect_bytes(det)
        if connect is not None and connect > size:
            pick = (f"{why} Make connecting cheaper: the {det['mcp.connect.tools']} tool definitions "
                    f"and the instructions are {connect:,} bytes (~{connect // 4:,} tokens), more than "
                    f"any one answer, and an agent reads them in every session.")
        else:
            pick = (f"{why} Make `{step}` cheaper: the model reads {size:,} bytes "
                    f"(~{size // 4:,} tokens) of its answer, the most an agent receives in these flows.")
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
                      for fixed, pct, text, *_ in rises] + [""]
        else:
            lines += ["Nothing rose among the comparable metrics.", ""]

    lines += ["## Largest answers (bytes; tokens ≈ bytes / 4)", "",
              "Model bytes are what the model reads (`structuredContent` for MCP, stdout for the "
              "CLI); whole bytes are the whole MCP response, which Codex code mode and ChatGPT read.", "",
              "| Step | Model bytes | Tokens (estimate) | Whole bytes |", "| --- | --: | --: | --: |"]
    lines += [f"| {s} | {v:,} | ~{v // 4:,} | {w:,} |" for v, s, w in sizes[:TOP]] + [""]
    connect = connect_bytes(det)
    if connect is not None:
        lines += [f"MCP connect: {det['mcp.connect.tools']} tools; tool definitions and instructions "
                  f"are {connect:,} bytes (~{connect // 4:,} tokens).", ""]

    slow = sorted(((t["median_ms"], s) for s, t in flows["timings"].items() if s != "mcp.connect"),
                  reverse=True)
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
    parser.add_argument("--issue-title", help="file for the title of the issue this week needs")
    args = parser.parse_args()
    results = [load(path) for path in (args.flows, args.flows_before, args.ui, args.ui_before)]
    text = report(*results, args.flows_before_run, args.ui_before_run)
    if args.issue_title:
        Path(args.issue_title).write_text(issue_title(comparable_rises(*results)[0]))
    if args.out:
        Path(args.out).write_text(text)
    print(text)


if __name__ == "__main__":
    main()
