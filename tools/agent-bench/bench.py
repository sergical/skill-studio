#!/usr/bin/env python3
# ============================================================================
# Skill Studio - agent benchmark runner
# Runs each (harness, model, method) cell on a fresh synthetic fixture, checks
# that the fixture did not change, scores the answer against ground truth and
# appends one record per run to a JSONL file. `report` aggregates the records.
# ============================================================================
"""Agent benchmark: do agents answer skill questions better with Skill Studio?

  python3 tools/agent-bench/bench.py run --matrix tools/agent-bench/matrix.json
  python3 tools/agent-bench/bench.py report
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from pathlib import Path

import fixture
import jobs
from harnesses import ADAPTERS, CALL_LOG, Run, mcp_tools, sandboxed

BENCH = Path(__file__).resolve().parent
REPO = BENCH.parents[1]
RESULTS = BENCH / "results"
BOXED_MATRIX = BENCH / "matrix-boxed.json"
BOXED_SIZE = 200
BOXED_SEED = 20261129
PRICES = RESULTS / "prices.json"
PROMPTS = BENCH / "prompts"
SUMMARY = RESULTS / "results.json"
JOBS_RAW = RESULTS / "runs-jobs.jsonl"
JOBS_SUMMARY = RESULTS / "jobs.json"
MARKETING = REPO / "packages" / "marketing" / "src" / "data" / "agent-benchmark.json"
# A fresh HOME is not a sandbox: an agent can still read the real home by full path.
# Agent installs live in these folders, so their paths in the output are expected.
AGENT_INSTALL_DIRS = {".volta", ".vite-plus"}
REAL_HOME_PATH = re.compile(re.escape(f"{Path.home()}/") + r"([^/\"'\s\\]+)")
PATH_REST = re.compile(r"[^\"'\s\\]*")
TIMEOUT_S = 900
TOOL_CALL_LIMIT = 32
WRITE_LOCK = threading.Lock()


def reads_real_home(text: str, workdir: Path) -> bool:
    # A path toward the run folder can be cut short by the agent's own `head -c`.
    run_root = str(workdir.resolve())
    for match in REAL_HOME_PATH.finditer(text):
        if match.group(1) in AGENT_INSTALL_DIRS:
            continue
        path = match.group(0) + PATH_REST.match(text, match.end()).group(0)
        if not (path.startswith(run_root) or run_root.startswith(path)):
            return True
    return False


def load_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text().splitlines() if line.strip()]


def parse_stream(text: str) -> list[dict]:
    events = []
    for line in text.splitlines():
        line = line.strip()
        if line.startswith("{"):
            try:
                events.append(json.loads(line))
            except json.JSONDecodeError:
                pass
    return events


TASK_PROMPTS = {"usage": "task.md", "update": "task_update.md", "share": "task_share.md"}
QUESTIONS = {"usage": ("q1", "q2", "q3", "q4"), "update": ("u1", "u2"), "share": ("s1", "s2")}


def task_of(record: dict) -> str:
    return record.get("task", "usage")


def run_id_for(cell: dict, rep: int, size: int = fixture.DEFAULT_SIZE, seed: int = fixture.SEED) -> str:
    base = f"{cell['harness']}--{cell['model'].replace('/', '_')}--{cell['method']}--{rep}"
    if size != fixture.DEFAULT_SIZE:
        base += f"--size{size}"
    if seed != fixture.SEED:
        base += f"--seed{seed}"
    return base if cell["task"] == "usage" else f"{cell['task']}--{base}"


def source_revision(revision: str) -> str:
    return subprocess.check_output(["git", "rev-parse", "--verify", "--end-of-options", revision + "^{commit}"],
                                   cwd=REPO, text=True).strip()


def require_build(build_id: str, revision: str) -> None:
    if not build_id.startswith(revision + ":") or not build_id[len(revision) + 1:]:
        raise SystemExit(f"Expected a release stamped for {revision}, got {build_id!r}.")


def same_experiment(record: dict, args) -> bool:
    """A record from this fixture version, size and seed, so a run or report never mixes in another."""
    return (
        record.get("truth", {}).get("fixture_version") == fixture.FIXTURE_VERSION
        and record.get("size", fixture.DEFAULT_SIZE) == args.size
        and record.get("seed", fixture.SEED) == args.seed
    )


def prompt_for(task: str, method: str, home: Path, truth: dict, prompts: Path) -> str:
    text = (prompts / TASK_PROMPTS[task]).read_text()
    text = text.replace("{home}", str(home)).replace("{today}", truth["today"]).replace("{window_start}", truth["window_start"])
    return text + "\n" + (prompts / f"method_{method}.md").read_text()


# ----------------------------------------------------------------------------
# Scoring
# ----------------------------------------------------------------------------


def extract_answer(text: str) -> dict | None:
    blocks = re.findall(r"```(?:json)?\s*(\{.*?\})\s*```", text, re.S)
    for block in reversed(blocks):
        try:
            return json.loads(block)
        except json.JSONDecodeError:
            continue
    return None


def as_int(value) -> int | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, int):
        return value
    if isinstance(value, float) and value.is_integer():
        return int(value)
    if isinstance(value, str) and value.strip().isascii() and value.strip().isdigit():
        return int(value)
    return None


AGENT_ALIASES = {"claude": "claude-code", "claude code": "claude-code", "open-code": "opencode", "pi-agent": "pi", "cursor": "grok-build", "cursor-agent": "grok-build", "grok": "grok-build"}


def norm(value) -> str:
    text = str(value or "").strip().lower()
    return AGENT_ALIASES.get(text, text)


def rows_of(answer: dict, key: str) -> list:
    value = answer.get(key)
    return value if isinstance(value, list) else []


def f1(got: set, want: set) -> float:
    if not got and not want:
        return 1.0
    hits = len(got & want)
    return round(2 * hits / (len(got) + len(want)), 4)


def score(task: str, answer: dict | None, truth: dict) -> dict:
    scorer = {"usage": score_usage, "update": score_update, "share": score_share}[task]
    try:
        return scorer(answer if isinstance(answer, dict) else {}, truth)
    except (TypeError, AttributeError):
        return scorer({}, truth)


def finish(out: dict, task: str) -> dict:
    out["correct"] = sum(bool(out[q]) for q in QUESTIONS[task])
    out["questions"] = len(QUESTIONS[task])
    return out


def score_update(answer: dict, truth: dict) -> dict:
    want = {(r["skill"], r["agent"]) for r in truth["u2"]}
    got = {(norm(r.get("skill")), norm(r.get("agent"))) for r in rows_of(answer, "u2") if isinstance(r, dict)}
    return finish({"u1": as_int(answer.get("u1")) == truth["u1"], "u2": got == want, "u2_f1": f1(got, want)}, "update")


def score_share(answer: dict, truth: dict) -> dict:
    got_repos = {}
    for row in rows_of(answer, "s1"):
        if isinstance(row, dict) and row.get("repo"):
            repo = norm(row["repo"]).removeprefix("https://github.com/").removesuffix(".git")
            got_repos[repo] = as_int(row.get("skills"))
    want_files = set(truth["s2"])
    got_files = {norm(x) for x in rows_of(answer, "s2") if isinstance(x, str)}
    return finish({"s1": got_repos == truth["s1"], "s2": got_files == want_files, "s2_f1": f1(got_files, want_files)}, "share")


def score_usage(answer: dict, truth: dict) -> dict:
    if not answer:
        return finish({"q1": False, "q2": False, "q3": False, "q4": False, "q3_names": 0.0, "q3_counts": 0.0}, "usage")
    want = {row["skill"]: row["uses"] for row in truth["q3"]}
    got = {}
    for row in rows_of(answer, "q3"):
        if isinstance(row, dict) and row.get("skill"):
            got[str(row["skill"]).strip().lower()] = as_int(row.get("uses"))
    names = sum(1 for s in want if s in got) / len(want)
    counts = sum(1 for s, n in want.items() if got.get(s) == n) / len(want)
    out = {
        "q1": as_int(answer.get("q1")) == truth["q1"],
        "q2": as_int(answer.get("q2")) == truth["q2"],
        "q3": counts == 1.0 and len(got) == len(want),
        "q4": as_int(answer.get("q4")) == truth["q4"],
        "q3_names": names,
        "q3_counts": counts,
    }
    return finish(out, "usage")


# ----------------------------------------------------------------------------
# Prices (for harnesses that report tokens but not cost)
# ----------------------------------------------------------------------------


def load_prices(refresh: bool = False) -> dict:
    if PRICES.exists() and not refresh:
        return json.loads(PRICES.read_text())
    matrix = json.loads((BENCH / "matrix.json").read_text())
    wanted = {c.get("price_id") or c["model"] for c in matrix["cells"]}
    with urllib.request.urlopen("https://openrouter.ai/api/v1/models", timeout=30) as resp:
        models = json.load(resp)["data"]
    prices = {
        "fetched": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "source": "https://openrouter.ai/api/v1/models (USD per token)",
        "models": {
            m["id"]: {k: float(m["pricing"].get(k) or 0) for k in ("prompt", "completion", "input_cache_read", "input_cache_write")}
            for m in models
            if m["id"] in wanted
        },
    }
    RESULTS.mkdir(parents=True, exist_ok=True)
    PRICES.write_text(json.dumps(prices, indent=1, sort_keys=True) + "\n")
    return prices


def estimate_cost(cell: dict, tokens: dict, prices: dict) -> float | None:
    price = prices["models"].get(cell.get("price_id") or cell["model"])
    if not price:
        return None
    cache_read = price["input_cache_read"] or price["prompt"]
    cache_write = price["input_cache_write"] or price["prompt"]
    return round(
        tokens.get("input", 0) * price["prompt"]
        + tokens.get("cache_read", 0) * cache_read
        + tokens.get("cache_write", 0) * cache_write
        + (tokens.get("output", 0) + tokens.get("reasoning", 0)) * price["completion"],
        6,
    )


# ----------------------------------------------------------------------------
# One run
# ----------------------------------------------------------------------------


def run_agent(run: Run, cell: dict, prices: dict, args) -> tuple[dict, list[dict]]:
    """Count calls as the harness reports them, using its own event parser."""
    command, parse = ADAPTERS[run.harness]
    argv, env = command(run)
    if run.sandboxed:
        argv = sandboxed(argv, run)
    root = run.cwd.parent
    lines = []
    calls = 0
    unmetered = False
    leaked = False
    timed_out = False
    t0 = time.monotonic()
    with (root / "stdout.jsonl").open("wb") as log, (root / "stderr.txt").open("wb") as err, subprocess.Popen(
        argv, cwd=run.cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=err, start_new_session=True,
    ) as proc:
        def stop():
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                # macOS can return EPERM for an exited group with buffered output.
                if proc.poll() is None:
                    proc.kill()

        def timeout():
            nonlocal timed_out
            timed_out = True
            stop()

        active_stops = getattr(args, "active_stops", set())
        with WRITE_LOCK:
            if getattr(args, "cancelled", False):
                stop()
            active_stops.add(stop)
        timer = threading.Timer(TIMEOUT_S, timeout)
        timer.start()
        try:
            for raw in proc.stdout:
                log.write(raw)
                text = raw.decode(errors="replace")
                leaked = leaked or reads_real_home(text, args.workdir)
                events = parse_stream(text)
                lines.extend(events)
                # A finished turn can carry usage for a batch of earlier calls.
                event = parse(events)
                if event["tool_calls"]:
                    unmetered = True
                if event["turns"] and (event["cost_usd"] or sum(event["tokens"].values())):
                    unmetered = False
                if calls <= TOOL_CALL_LIMIT:
                    calls += event["tool_calls"]
                    if calls > TOOL_CALL_LIMIT:
                        stop()
            proc.wait()
        finally:
            timer.cancel()
            with WRITE_LOCK:
                active_stops.remove(stop)
            if proc.poll() is None:
                stop()

    duration = time.monotonic() - t0
    parsed = parse(lines)
    capped = parsed["tool_calls"] > TOOL_CALL_LIMIT
    # A deliberate stop is a scored failure. Do not turn the kill signal or
    # a missing final turn into a retryable harness error.
    error = None
    if not capped:
        if timed_out:
            error = f"timeout {TIMEOUT_S}s"
        elif proc.returncode:
            error = f"exit {proc.returncode}"
        error = parsed.get("error") or error
        if not error and not run.jobs and not parsed["turns"]:
            error = "harness reported no completed model turn"
    answer = None if capped else extract_answer(parsed["answer"])
    if leaked:
        error, answer = "read the real home", None
    if capped and unmetered:
        parsed["cost_usd"] = None
    elif parsed["cost_usd"] is None:
        parsed["cost_usd"] = estimate_cost(cell, parsed["tokens"], prices)
    return {**parsed, "answer": answer, "error": error, "duration_s": round(duration, 1),
            "usage_incomplete": capped and (unmetered or not sum(parsed["tokens"].values())),
            "tool_call_limit": TOOL_CALL_LIMIT, "call_limit_exceeded": capped}, lines


def add_cost(spent: float | None, record: dict) -> float | None:
    if spent is None or (record.get("call_limit_exceeded") and record["cost_usd"] is None):
        return None
    return spent + (record["cost_usd"] or 0)


def total_cost(attempts: list[dict]) -> float | None:
    spent = 0.0
    for record in attempts:
        spent = add_cost(spent, record)
    return spent


def reported_cost(attempts: list[dict]) -> float | None:
    spent = total_cost(attempts)
    return None if spent is None else round(spent, 2)


def cost_text(cost: float | None) -> str:
    return "unknown" if cost is None else f"${cost}"


def save_attempt(args, record: dict) -> None:
    with WRITE_LOCK:
        with args.out.open("a") as f:
            f.write(json.dumps(record) + "\n")
        args.spent = add_cost(args.spent, record)


def budget_stopped(args) -> bool:
    if args.max_spend is None:
        return False
    if args.spent is None:
        print("Stopped: a run exceeded the tool-call limit without reporting cost.", flush=True)
        return True
    if args.spent >= args.max_spend:
        print(f"Stopped: ${args.spent:.2f} spent, limit ${args.max_spend:.2f}", flush=True)
        return True
    return False


def run_once(cell: dict, rep: int, args, prices: dict) -> dict:
    run_id = run_id_for(cell, rep, args.size, args.seed)
    task = cell["task"]
    root = args.workdir / run_id
    started = datetime.now(timezone.utc)
    shutil.rmtree(root / "rt", ignore_errors=True)
    truth = fixture.build(root / "fixture", started, task, args.size, args.seed)
    home = root / "fixture" / "home"
    cwd = root / "cwd"
    cwd.mkdir(parents=True, exist_ok=True)
    run = Run(
        harness=cell["harness"], model=cell["model"], method=cell["method"],
        prompt=prompt_for(task, cell["method"], home, truth, args.prompts), cwd=cwd, runtime=root / "rt",
        home=home, skill_studio=args.skill_studio, wrapper_dir=root / "bin", sandboxed=args.sandbox,
    )
    load_before = os.getloadavg()
    parsed, _ = run_agent(run, cell, prices, args)
    load_after = os.getloadavg()
    intact = fixture.fixture_hash(home) == truth["fixture_hash"]
    record = {
        "id": run_id, "task": task, "harness": cell["harness"], "model": cell["model"], "label": cell.get("label", cell["model"]),
        "method": cell["method"], "rep": rep, "size": args.size, "seed": args.seed, "started": started.isoformat(timespec="seconds"),
        "binary_sha256": args.binary_sha256, "build_id": args.build_id, "sandboxed": args.sandbox,
        "load_before": load_before, "load_after": load_after,
        **parsed, "fixture_intact": intact, "score": score(task, parsed["answer"], truth),
        "truth": {k: truth[k] for k in (*QUESTIONS[task], "fixture_version")},
    }
    if args.custom_prompts:
        record["custom_prompts"] = args.custom_prompts
    save_attempt(args, record)
    print(
        f"{run_id}: {record['score']['correct']}/{record['score']['questions']} {record['duration_s']}s "
        f"{cost_text(record['cost_usd'])} tools={record['tool_calls']}"
        f"{' CALL LIMIT EXCEEDED' if record['call_limit_exceeded'] else ''}"
        f"{'' if intact else ' FIXTURE CHANGED'}{' ERROR ' + str(record['error']) if record['error'] else ''}",
        flush=True,
    )
    return record


def expand(matrix: dict, args) -> list[dict]:
    cells = []
    for cell in matrix["cells"]:
        for task in cell.get("tasks", ["usage"]):
            for method in cell.get("methods", matrix["methods"]):
                cells.append({**cell, "task": task, "method": method})
    if args.task:
        cells = [c for c in cells if c["task"] in args.task]
    if args.harness:
        cells = [c for c in cells if c["harness"] in args.harness]
    if args.method:
        cells = [c for c in cells if c["method"] in args.method]
    if args.model:
        cells = [c for c in cells if c["model"] in args.model]
    return cells


def run_queues(args, queues, drain) -> None:
    args.active_stops = set()
    args.cancelled = False
    with ThreadPoolExecutor(max_workers=len(queues) or 1) as pool:
        try:
            list(pool.map(drain, queues.values()))
        except KeyboardInterrupt:
            # The harnesses run in private process groups, outside the terminal's Ctrl-C.
            with WRITE_LOCK:
                args.cancelled = True
                for stop in args.active_stops:
                    stop()
            raise


def cmd_run(args) -> None:
    matrix = json.loads(args.matrix.read_text())
    cells = expand(matrix, args)
    runs = args.runs or matrix.get("runs", 3)
    attempts = [r for r in load_jsonl(args.out) if same_experiment(r, args)]
    done = {r["id"] for r in attempts if scored(r) or not args.retry_errors}
    if any(r.get("binary_sha256") != args.binary_sha256 or r.get("sandboxed") != args.sandbox
           or r.get("custom_prompts") != args.custom_prompts
           for r in attempts):
        raise SystemExit("Output contains a different binary or sandbox or prompt set. Start a fresh results file.")
    prices = load_prices()
    queues: dict[str, list[tuple[dict, int]]] = defaultdict(list)
    for rep in range(1, runs + 1):
        for cell in cells:
            if run_id_for(cell, rep, args.size, args.seed) not in done:
                queues[cell["harness"]].append((cell, rep))
    total = sum(len(q) for q in queues.values())
    print(f"{total} runs to do across {len(queues)} harnesses (skipping {len(done)} done)", flush=True)
    if args.dry_run:
        for harness, q in queues.items():
            for cell, rep in q:
                print(f"  {cell['task']} {harness} {cell['model']} {cell['method']} #{rep}")
        return
    if args.workdir is None:
        args.workdir = Path(tempfile.mkdtemp(prefix="skill-studio-bench-", dir="/tmp"))
    args.workdir = args.workdir.resolve()
    print(f"Run logs: {args.workdir}", flush=True)
    args.out.parent.mkdir(parents=True, exist_ok=True)

    args.spent = total_cost(attempts)
    slots = threading.Semaphore(args.jobs)

    def drain(queue):
        for cell, rep in queue:
            with slots:
                if args.cancelled or budget_stopped(args):
                    return
                try:
                    run_once(cell, rep, args, prices)
                except Exception as exc:  # one broken run must not stop the matrix
                    print(f"{cell['harness']} {cell['model']} {cell['method']} #{rep}: crashed: {exc}", file=sys.stderr, flush=True)
                finally:
                    root = args.workdir / run_id_for(cell, rep, args.size, args.seed)
                    fixture.remove_fixture(root / "fixture")
                    for folder in ("cwd", "rt", "bin"):
                        shutil.rmtree(root / folder, ignore_errors=True)

    run_queues(args, queues, drain)


# ----------------------------------------------------------------------------
# Report
# ----------------------------------------------------------------------------


def spread(values: list[float]) -> dict | None:
    values = [v for v in values if v is not None]
    if not values:
        return None
    return {"median": round(statistics.median(values), 4), "min": round(min(values), 4), "max": round(max(values), 4)}


def answer_key(task: str, answer: dict | None) -> str:
    a = answer or {}
    if task == "usage":
        rows = sorted(((r.get("skill"), r.get("uses")) for r in rows_of(a, "q3") if isinstance(r, dict)), key=str)
        return json.dumps([a.get("q1"), a.get("q2"), a.get("q4"), rows], default=str)
    if task == "update":
        rows = sorted((norm(r.get("skill")), norm(r.get("agent"))) for r in rows_of(a, "u2") if isinstance(r, dict))
        return json.dumps([a.get("u1"), rows], default=str)
    repos = sorted(((norm(r.get("repo")), r.get("skills")) for r in rows_of(a, "s1") if isinstance(r, dict)), key=str)
    return json.dumps([repos, sorted(norm(x) for x in rows_of(a, "s2") if isinstance(x, str))], default=str)


def agreement(task: str, answers: list[dict | None]) -> float:
    keys = [answer_key(task, a) for a in answers]
    return round(Counter(keys).most_common(1)[0][1] / len(keys), 2) if keys else 0.0


def scored(record: dict) -> bool:
    # The cap always earns zero credit, even if a safety check also failed.
    # A safety failure still blocks publication.
    return record.get("call_limit_exceeded", False) or (record["fixture_intact"] and not record["error"])


def cell_row(task: str, harness: str, model: str, method: str, runs: list[dict]) -> dict:
    valid = [r for r in runs if scored(r)]
    measured = [r for r in valid if not r.get("usage_incomplete")]
    complete = len(measured) == len(valid)
    questions = QUESTIONS[task]
    return {
        "task": task, "harness": harness, "model": model, "label": runs[0]["label"], "method": method,
        "runs": len(runs), "errors": sum(1 for r in runs if r["error"]),
        "fixture_changed": sum(1 for r in runs if not r["fixture_intact"]),
        "scored": len(valid),
        "over_limit": sum(1 for r in runs if r.get("call_limit_exceeded")),
        "questions": len(questions),
        "correct": spread([r["score"]["correct"] for r in valid]),
        "correct_share": spread([r["score"]["correct"] / len(questions) for r in valid]),
        "per_question": {q: round(sum(bool(r["score"][q]) for r in valid) / len(valid), 2) if valid else None for q in questions},
        "duration_s": spread([r["duration_s"] for r in valid]),
        "cost_usd": spread([r["cost_usd"] for r in valid]),
        "cost_source": runs[0]["cost_source"],
        "tokens": spread([sum(r["tokens"].values()) for r in measured]),
        "turns": spread([r.get("turns") for r in valid]),
        # Count the full job, including repeated context. Medians cannot be added to recover spend.
        "totals": {
            "seconds": round(sum(r["duration_s"] for r in valid), 4),
            "cost": round(sum(r["cost_usd"] for r in valid), 6) if all(r["cost_usd"] is not None for r in valid) else None,
            "tokens": sum(sum(r["tokens"].values()) for r in valid) if complete else None,
            "cache_reads": sum(r["tokens"].get("cache_read", 0) for r in valid) if complete else None,
            "calls": sum(r["tool_calls"] for r in valid),
        },
        "tool_calls": spread([r["tool_calls"] for r in valid]),
        "agreement": agreement(task, [r["answer"] for r in valid]),
    }


def method_summary(rows: list[dict]) -> dict:
    return {
        "cells": len(rows),
        **{
            metric: spread([r[metric]["median"] for r in rows if r[metric]])
            for metric in ("correct_share", "duration_s", "cost_usd", "tool_calls")
        },
    }


def cmd_report(args) -> None:
    attempts = load_jsonl(args.out)
    attempts = [r for r in attempts if same_experiment(r, args)]
    records = list({r["id"]: r for r in attempts}.values())
    matrix = json.loads(args.matrix.read_text())
    no_filter = argparse.Namespace(task=None, harness=None, method=None, model=None)
    expected = {run_id_for(c, rep, args.size, args.seed) for c in expand(matrix, no_filter) for rep in range(1, matrix.get("runs", 3) + 1)}
    records = [r for r in records if r["id"] in expected]
    attempts = [r for r in attempts if r["id"] in expected]
    identities = {(r.get("binary_sha256"), r.get("sandboxed")) for r in attempts}
    if len(identities) > 1:
        raise SystemExit("The runs used different binaries or sandboxes.")
    missing = sorted(expected - {r["id"] for r in records if scored(r)})
    if missing and not args.partial:
        raise SystemExit(f"{len(missing)} runs have no scored result, for example {missing[0]}. Run them, or pass --partial.")
    grouped: dict[tuple, list[dict]] = defaultdict(list)
    for r in records:
        grouped[(task_of(r), r["harness"], r["model"], r["method"])].append(r)
    rows = [cell_row(*key, runs) for key, runs in sorted(grouped.items(), key=lambda kv: (fixture.TASKS.index(kv[0][0]), kv[0][1:]))]
    tasks = {}
    for task in fixture.TASKS:
        task_rows = [r for r in rows if r["task"] == task]
        if not task_rows:
            continue
        task_records = [r for r in records if task_of(r) == task]
        by_method: dict[str, list[dict]] = defaultdict(list)
        for row in task_rows:
            by_method[row["method"]].append(row)
        tasks[task] = {
            "runs": len(task_records),
            "questions": list(QUESTIONS[task]),
            "truth": task_records[0]["truth"],
            "overall": {method: method_summary(rs) for method, rs in sorted(by_method.items())},
        }
    summary = {
        "generated": max((r["started"] for r in records), default=None),
        "build_id": records[0].get("build_id") if records else None,
        "binary_sha256": records[0].get("binary_sha256") if records else None,
        "seed": args.seed,
        "fixture_version": records[0]["truth"]["fixture_version"] if records else None,
        "size": args.size,
        "total_runs": len(records),
        "total_cost_usd": reported_cost(attempts),
        "tasks": tasks,
        "cells": rows,
    }
    publish = (not missing and not args.partial and matrix == json.loads(BOXED_MATRIX.read_text())
               and (args.size, args.seed) == (BOXED_SIZE, BOXED_SEED)
               and all(r.get("sandboxed") is True and r.get("binary_sha256") and not r.get("custom_prompts")
                       and re.fullmatch(r"[0-9a-f]{40}:.+", r.get("build_id") or "") for r in records))
    if publish:
        for record in records:
            require_build(record["build_id"], args.revision)
            if record["error"] or not record["fixture_intact"]:
                raise SystemExit(f"{record['id']} failed safety checks. Use --partial for research.")
            if record["cost_usd"] is None or not sum(record["tokens"].values()):
                raise SystemExit(f"{record['id']} lacks cost or token data for the homepage. Use --partial for research.")
        loads = [row[key][0] for row in attempts for key in ("load_before", "load_after")
                 if row.get(key)]
        summary["load_1m"] = ({"min": min(loads), "max": max(loads)} if loads else None)
        outliers = []
        for group in grouped.values():
            middle = statistics.median(r["duration_s"] for r in group)
            for r in group:
                if r["duration_s"] > 3 * middle and r["duration_s"] > middle + 60:
                    outliers.append({"id": r["id"], "duration_s": r["duration_s"],
                                     "cell_median_s": middle, "load_before": r.get("load_before"),
                                     "load_after": r.get("load_after")})
        summary["timing_outliers"] = outliers
        for outlier in outliers:
            print(f"Repeat separately for timing: {outlier['id']} ({outlier['duration_s']} s)")
    summary_path = SUMMARY if publish else args.out.with_suffix(".summary.json")
    summary_path.write_text(json.dumps(summary, indent=1) + "\n")
    if publish:
        public_tasks = {task: {k: v for k, v in t.items() if k != "truth"} for task, t in tasks.items()}
        # The chart needs the individual runs in repeat order. Keep prompts,
        # answers and fixture paths out of the browser bundle.
        for cell in rows:
            group = grouped[(cell["task"], cell["harness"], cell["model"], cell["method"])]
            cell["trials"] = [
                {"rep": r["rep"], "tokens": sum(r["tokens"].values()),
                 "cache_reads": r["tokens"].get("cache_read", 0), "cost": r["cost_usd"],
                 "seconds": r["duration_s"], "calls": r["tool_calls"],
                 "correct": r["score"]["correct"]}
                for r in sorted(group, key=lambda record: record["rep"])
            ]
        public = {**summary, "tasks": public_tasks}
        MARKETING.write_text(json.dumps(public, indent=1) + "\n")
    print(f"{len(records)} runs, {cost_text(summary['total_cost_usd'])} -> {summary_path}"
          + (f" and {MARKETING.relative_to(REPO)}" if publish else ""))
    for row in rows:
        c, d, k = row["correct"], row["duration_s"], row["cost_usd"]
        print(f"  {row['task']:6} {row['harness']:8} {row['label']:14} {row['method']:4} correct {c and c['median']}/{row['questions']}  {d and d['median']}s  {cost_text(k and k['median'])}  agree {row['agreement']}"
              + (f"  over limit {row['over_limit']}/{row['runs']}" if row["over_limit"] else ""))


# ----------------------------------------------------------------------------
# Jobs: write tasks scored by the end state on disk (jobs.py)
# ----------------------------------------------------------------------------


def job_run_id(cell: dict, rep: int, seed: int) -> str:
    base = f"{cell['job']}--{cell['harness']}--{cell['model'].replace('/', '_')}--{cell['method']}--{rep}"
    return base if seed == jobs.realistic_home.SEED else f"{base}--seed{seed}"


def call_metrics(harness: str, lines: list[dict], skill_studio: Path, call_log: Path) -> dict:
    """MCP calls from the agent's stream, CLI calls from the wrapper's log.
    A run uses one method, so the two lists never interleave."""
    write_tools = set(mcp_tools(skill_studio)[1])
    calls, result_bytes = (jobs.claude_calls if harness == "claude" else jobs.codex_calls)(lines, write_tools)
    calls += jobs.logged_cli_calls(call_log)
    return {"studio_calls": sum(1 for c in calls if c["tool"]), "wrong_calls": jobs.wrong_calls(calls),
            "tool_result_bytes": result_bytes, "studio_tools": [c["tool"] for c in calls if c["tool"]]}


def run_job_once(cell: dict, rep: int, args, prices: dict) -> dict:
    run_id = job_run_id(cell, rep, args.seed)
    job = cell["job"]
    root = args.workdir / run_id
    started = datetime.now(timezone.utc)
    if root.exists():
        for folder, dirs, files in os.walk(root):
            for name in dirs + files:
                path = Path(folder) / name
                if not path.is_symlink():
                    path.chmod(path.stat().st_mode | 0o200)
        shutil.rmtree(root)
    home = root / "fixture" / "home"
    truth = jobs.build(home, started, job, args.skill_studio, args.seed)
    if job not in jobs.WRITE_JOBS:
        fixture.make_read_only(home)
        truth["fixture_hash"] = fixture.fixture_hash(home)
    cwd = root / "cwd"
    cwd.mkdir(parents=True, exist_ok=True)
    run = Run(
        harness=cell["harness"], model=cell["model"], method=cell["method"],
        prompt=jobs.prompt(job, cell["method"], home, truth, args.prompts), cwd=cwd, runtime=root / "rt",
        home=home, skill_studio=args.skill_studio, wrapper_dir=root / "bin", sandboxed=args.sandbox, jobs=True,
    )
    parsed, lines = run_agent(run, cell, prices, args)
    metrics = call_metrics(cell["harness"], lines, args.skill_studio, run.wrapper_dir / CALL_LOG)
    intact = job in jobs.WRITE_JOBS or fixture.fixture_hash(home) == truth["fixture_hash"]
    result = ({"success": False} if parsed["call_limit_exceeded"]
              else jobs.score(job, truth, home, parsed["answer"]))
    tokens_in, tokens_out = (None, None) if parsed["usage_incomplete"] else jobs.tokens_in_out(parsed["tokens"])
    record = {
        "id": run_id, "job": job, "harness": cell["harness"], "model": cell["model"], "label": cell.get("label", cell["model"]),
        "method": cell["method"], "rep": rep, "seed": args.seed, "started": started.isoformat(timespec="seconds"),
        **parsed, **metrics, "tokens_in": tokens_in, "tokens_out": tokens_out,
        "fixture_intact": intact, "score": result, "success": result["success"] and intact and not parsed["error"],
    }
    save_attempt(args, record)
    print(
        f"{run_id}: {'OK' if record['success'] else 'FAIL'} {record['duration_s']}s {cost_text(record['cost_usd'])} "
        f"calls={record['tool_calls']} wrong={record['wrong_calls']} result_bytes={record['tool_result_bytes']} "
        f"tokens={f'{tokens_in}/{tokens_out}' if tokens_in is not None else 'unknown'}"
        f"{' CALL LIMIT EXCEEDED' if record['call_limit_exceeded'] else ''}"
        f"{'' if intact else ' FIXTURE CHANGED'}{' ERROR ' + str(record['error']) if record['error'] else ''}",
        flush=True,
    )
    return record


def cmd_jobs(args) -> None:
    matrix = json.loads(args.matrix.read_text())
    runs = args.runs or matrix.get("runs", 3)
    cells = [{**cell, "job": job, "method": method} for cell in matrix["cells"]
             for job in cell.get("jobs", matrix["jobs"]) for method in cell.get("methods", matrix["methods"])]
    cells = [c for c in cells if (not args.job or c["job"] in args.job) and (not args.harness or c["harness"] in args.harness)
             and (not args.method or c["method"] in args.method)]
    attempts = load_jsonl(args.out)
    done = {r["id"] for r in attempts if r.get("call_limit_exceeded") or not r.get("error") or not args.retry_errors}
    prices = load_prices()
    queues: dict[str, list[tuple[dict, int]]] = defaultdict(list)
    for rep in range(1, runs + 1):
        for cell in cells:
            if job_run_id(cell, rep, args.seed) not in done:
                queues[cell["harness"]].append((cell, rep))
    print(f"{sum(len(q) for q in queues.values())} job runs to do (skipping {len(done)} done)", flush=True)
    if args.dry_run:
        for harness, q in queues.items():
            for cell, rep in q:
                print(f"  {cell['job']} {harness} {cell['model']} {cell['method']} #{rep}")
        return
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.spent = total_cost(attempts)
    slots = threading.Semaphore(args.jobs)

    def drain(queue):
        for cell, rep in queue:
            with slots:
                if args.cancelled or budget_stopped(args):
                    return
                try:
                    run_job_once(cell, rep, args, prices)
                except Exception as exc:  # one broken run must not stop the matrix
                    print(f"{cell['job']} {cell['harness']} {cell['method']} #{rep}: crashed: {exc}", file=sys.stderr, flush=True)

    run_queues(args, queues, drain)


def job_rows(records: list[dict]) -> list[dict]:
    """One row per job, harness, model and method: success rate and the
    medians of what the agent paid, over runs that ended without an error."""
    grouped: dict[tuple, list[dict]] = defaultdict(list)
    for r in records:
        grouped[(r["job"], r["harness"], r["model"], r["method"])].append(r)
    rows = []
    for (job, harness, model, method), runs in sorted(grouped.items(), key=lambda kv: (jobs.JOBS.index(kv[0][0]), kv[0][1:])):
        valid = [r for r in runs if not r["error"] and r["fixture_intact"]]

        def median(key):
            values = [r[key] for r in valid if r.get(key) is not None]
            return round(statistics.median(values), 4) if values else None

        rows.append({
            "job": job, "harness": harness, "model": model, "label": runs[0]["label"], "method": method,
            "runs": len(runs), "scored": len(valid), "errors": sum(1 for r in runs if r["error"]),
            "fixture_changed": sum(1 for r in runs if not r["fixture_intact"]),
            "over_limit": sum(1 for r in runs if r.get("call_limit_exceeded")),
            "success": sum(1 for r in runs if r["success"] and not r["error"] and r["fixture_intact"]),
            "calls": median("tool_calls"), "studio_calls": median("studio_calls"), "wrong_calls": median("wrong_calls"),
            "tokens_in": median("tokens_in"), "tokens_out": median("tokens_out"),
            "tool_result_bytes": median("tool_result_bytes"), "duration_s": median("duration_s"), "cost_usd": median("cost_usd"),
        })
    return rows


def jobs_markdown(rows: list[dict]) -> str:
    lines = ["Success counts every run. A tool-call overrun, an error or a changed read-only home fails the job. "
             "The other columns are medians over the runs without an error.", "",
             "| Job | Agent | Method | Success | Calls | Wrong calls | Input tokens | Output tokens | Tool-result bytes | Time | Cost |",
             "| --- | --- | --- | --: | --: | --: | --: | --: | --: | --: | --: |"]

    def num(v, fmt="{:,.0f}"):
        return "-" if v is None else fmt.format(v)

    for r in rows:
        lines.append(f"| {r['job']} | {r['harness']} {r['label']} | {r['method']} | {r['success']}/{r['runs']} | "
                     f"{num(r['calls'])} | {num(r['wrong_calls'])} | {num(r['tokens_in'])} | {num(r['tokens_out'])} | "
                     f"{num(r['tool_result_bytes'])} | {num(r['duration_s'])} s | {num(r['cost_usd'], '${:.3f}')} |")
    return "\n".join(lines) + "\n"


def rescore(records: list[dict], args) -> None:
    """Scores each run again with the current checks, on the home and the
    output it left in `--workdir`. The start state is rebuilt from the seed:
    the home's skill files and links do not depend on the day it was built."""
    built: dict[str, dict] = {}
    for r in records:
        if r.get("call_limit_exceeded"):
            continue  # Even a correct final state cannot undo a call-limit failure.
        home = args.workdir / r["id"] / "fixture" / "home"
        if not home.is_dir():
            print(f"{r['id']}: its home is gone, kept as scored", flush=True)
            continue
        if r["job"] not in built:
            scratch = Path(tempfile.mkdtemp(prefix="rescore-"))
            built[r["job"]] = jobs.build(scratch / "home", datetime.now(timezone.utc), r["job"], args.skill_studio, r.get("seed", args.seed))
            shutil.rmtree(scratch)
        truth = built[r["job"]]
        log = home.parents[1] / "bin" / CALL_LOG
        if r["method"] == "cli" and not log.exists():
            print(f"{r['id']}: a CLI run from before the call log, its call counts kept as recorded", flush=True)
        else:
            r |= call_metrics(r["harness"], parse_stream((home.parents[1] / "stdout.jsonl").read_text()),
                              args.skill_studio, log)
        result = jobs.score(r["job"], truth, home, r["answer"])
        r["score"], r["success"] = result, result["success"] and r["fixture_intact"] and not r["error"]



def write_rescored(out: Path, records: list[dict]) -> Path:
    """Writes rescored records to a new file beside `out`; `out` stays as it is."""
    path = out.with_name(f"{out.stem}-rescored-{datetime.now(timezone.utc):%Y%m%dT%H%M%S%f}.jsonl")
    path.write_text("".join(json.dumps(r) + "\n" for r in records))
    return path


def cmd_jobs_report(args) -> None:
    attempts = [r for r in load_jsonl(args.out) if r.get("seed", jobs.realistic_home.SEED) == args.seed]
    if args.rescore:
        rescore(attempts, args)
        rescored = write_rescored(args.out, attempts)
        print(f"rescored {len(attempts)} runs -> {rescored} (the results file is unchanged)")
    records = list({r["id"]: r for r in attempts}.values())
    rows = job_rows(records)
    summary = {"generated": datetime.now(timezone.utc).isoformat(timespec="seconds"), "seed": args.seed,
               "total_runs": len(records), "total_cost_usd": reported_cost(attempts), "rows": rows}
    JOBS_SUMMARY.write_text(json.dumps(summary, indent=1) + "\n")
    print(jobs_markdown(rows))
    print(f"{len(records)} runs, {cost_text(summary['total_cost_usd'])} (every attempt) -> {JOBS_SUMMARY.relative_to(REPO)}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="cmd", required=True)
    run = sub.add_parser("run", help="run the matrix; skips runs already in the results file")
    run.add_argument("--matrix", type=Path, default=BOXED_MATRIX)
    run.add_argument("--runs", type=int, help="runs per cell (default: the matrix value)")
    run.add_argument("--harness", action="append")
    run.add_argument("--method", action="append")
    run.add_argument("--task", action="append", choices=fixture.TASKS)
    run.add_argument("--model", action="append")
    run.add_argument("--workdir", type=Path, help="private run and diagnostics folder (default: a fresh directory under /tmp)")
    run.add_argument("--skill-studio", type=Path, default=REPO / "target" / "release" / "skill-studio")
    run.add_argument("--prompts", type=Path, default=PROMPTS, help="folder with the task and method prompts")
    run.add_argument("--retry-errors", action="store_true", help="run again the runs that ended in an error")
    run.add_argument("--dry-run", action="store_true")
    run.add_argument("--size", type=int, default=BOXED_SIZE, help="skills in the fixture library")
    run.add_argument("--seed", type=int, default=BOXED_SEED, help="fixture seed")
    run.add_argument("--jobs", type=int, default=2, help="agents running at once")
    run.add_argument("--max-spend", type=float, default=30, help="stop scheduling new trials at this experiment’s total model cost (USD)")
    run.add_argument("--no-sandbox", dest="sandbox", action="store_false", help="run the agents without the macOS sandbox")
    report = sub.add_parser("report", help="aggregate the results file")
    sub.add_parser("prices", help="refresh the cached OpenRouter prices")
    report.add_argument("--matrix", type=Path, default=BOXED_MATRIX)
    report.add_argument("--partial", action="store_true", help="write the report even if some runs have no scored result")
    report.add_argument("--size", type=int, default=BOXED_SIZE, help="report only the runs at this fixture size")
    report.add_argument("--seed", type=int, default=BOXED_SEED, help="report only the runs with this fixture seed")
    for p in (run, report):
        p.add_argument("--out", type=Path, help="raw JSONL (default: a file for this source revision)")
    job_run = sub.add_parser("jobs", help="run the job suite (write jobs scored by the end state on disk)")
    job_run.add_argument("--matrix", type=Path, default=BENCH / "matrix-jobs.json")
    job_run.add_argument("--runs", type=int, help="runs per cell (default: the matrix value)")
    job_run.add_argument("--job", action="append", choices=jobs.JOBS)
    job_run.add_argument("--harness", action="append")
    job_run.add_argument("--method", action="append")
    job_run.add_argument("--workdir", type=Path, default=Path("/tmp/skill-studio-bench"))
    job_run.add_argument("--skill-studio", type=Path, default=REPO / "target" / "debug" / "skill-studio")
    job_run.add_argument("--prompts", type=Path, default=BENCH / "prompts")
    job_run.add_argument("--retry-errors", action="store_true")
    job_run.add_argument("--dry-run", action="store_true")
    job_run.add_argument("--seed", type=int, default=jobs.realistic_home.SEED)
    job_run.add_argument("--jobs", type=int, default=2, help="agents running at once")
    job_run.add_argument("--max-spend", type=float)
    job_run.add_argument("--no-sandbox", dest="sandbox", action="store_false")
    job_run.add_argument("--out", type=Path, default=JOBS_RAW)
    job_report = sub.add_parser("jobs-report", help="summarise the job runs")
    job_report.add_argument("--seed", type=int, default=jobs.realistic_home.SEED)
    job_report.add_argument("--out", type=Path, default=JOBS_RAW)
    job_report.add_argument("--rescore", action="store_true", help="score the runs again on the homes they left in --workdir")
    job_report.add_argument("--workdir", type=Path, default=Path("/tmp/skill-studio-bench"))
    job_report.add_argument("--skill-studio", type=Path, default=REPO / "target" / "debug" / "skill-studio")
    contract = sub.add_parser("contract", help="check one-call answers without a model")
    contract.add_argument("--size", type=int, action="append")
    contract.add_argument("--profile", choices=("debug", "release"), default="debug")
    contract.add_argument("--seed", type=int, default=fixture.SEED)
    contract.add_argument("--check", action="store_true")
    contract.add_argument("--update-baseline", action="store_true")
    contract.add_argument("--json-out", type=Path, default=RESULTS / "contracts.json")
    for command_parser in (run, report):
        command_parser.add_argument("--revision", default="HEAD", help="product commit expected in the release stamp (default: HEAD)")
    args = parser.parse_args()
    if args.cmd in ("run", "report"):
        args.revision = source_revision(args.revision)
        if args.out is None:
            args.out = RESULTS / f"runs-boxed-{args.revision[:8]}.jsonl"
    if args.cmd == "contract":
        import answer_contracts

        raise SystemExit(answer_contracts.run(args, score, QUESTIONS, REPO))
    if args.cmd == "jobs":
        args.skill_studio = args.skill_studio.resolve()
        if not args.skill_studio.exists():
            raise SystemExit(f"{args.skill_studio} missing. Build it: cargo build --workspace --all-features")
        cmd_jobs(args)
        return
    if args.cmd == "jobs-report":
        args.skill_studio = args.skill_studio.resolve()
        cmd_jobs_report(args)
        return
    if args.cmd == "run":
        args.skill_studio = args.skill_studio.resolve()
        if not args.skill_studio.exists():
            raise SystemExit(f"{args.skill_studio} missing. Build it: cargo build --workspace --all-features --release --bin skill-studio")
        args.binary_sha256 = hashlib.sha256(args.skill_studio.read_bytes()).hexdigest()
        args.build_id = subprocess.check_output([str(args.skill_studio), "--perf-build-id"], text=True).strip()
        args.custom_prompts = None
        if args.prompts.resolve() != PROMPTS.resolve():
            digest = hashlib.sha256()
            for template in sorted(args.prompts.glob("*.md")):
                digest.update(template.name.encode() + b"\0" + template.read_bytes() + b"\0")
            args.custom_prompts = digest.hexdigest()
        if not args.dry_run:
            require_build(args.build_id, args.revision)
        cmd_run(args)
    elif args.cmd == "report":
        cmd_report(args)
    else:
        load_prices(refresh=True)


if __name__ == "__main__":
    main()
