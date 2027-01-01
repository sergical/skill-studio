"""Pack install and update, then cleanup costs: remove, turn off for one agent, split, fix, set
invocation and park, each with its undo, through the built CLI and `skill-studio mcp`,
with the real `npx skills` and a local pack in a temporary home.

    cargo build --workspace --all-features --bins
    python3 tools/perf-flows.py --cli target/debug/skill-studio --label "$(git rev-parse --short HEAD)" --check

The home has the shape of a real one (`tools/agent-bench/realistic_home.py`:
90 projects, 180 skills, duplicates, broken headers and links, 30 days of
uses), plus 2 skills with broken YAML for Fix and 8 from one local pack.

For each step it records `npx` calls, journal events written, answer bytes
and, for MCP, model bytes (the `deterministic` metrics, the same on every
run) and wall time (median and p95, the `timings`). Each MCP run also
records what connecting costs: `tools/list` bytes, the tool count and the
server instructions' bytes. `--check` exits 1 when a deterministic metric is
higher than `docs/perf/flows-baseline.json`. `--compare <earlier JSON>`
prints the timing change and never fails. See docs/perf/README.md.
"""
import argparse
import datetime
import importlib.util
import json
import math
import os
from pathlib import Path
import platform
import queue
import re
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse

REPO = Path(__file__).resolve().parents[1]
BASELINE = REPO / "docs/perf/flows-baseline.json"
_spec = importlib.util.spec_from_file_location("perf_writes", REPO / "tools/perf-writes.py")
pw = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(pw)
_spec = importlib.util.spec_from_file_location("realistic_home", REPO / "tools/agent-bench/realistic_home.py")
realistic_home = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(realistic_home)
sys.modules["realistic_home"] = realistic_home  # jobs.py imports it by name
_spec = importlib.util.spec_from_file_location("jobs", REPO / "tools/agent-bench/jobs.py")
jobs = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(jobs)

# Bump when the workload changes, including the fixture created by realistic_home.
FIXTURE_VERSION = "realistic-home-v1"
# The pack: the CLI steps use the first four skills, the MCP steps the last four.
PACK_SKILLS = 8
FIX_SKILLS = ("broken-yaml-cli", "broken-yaml-mcp")
# Answers name the home and the pack; these stand in for the temp path and
# the loopback URL, so answer bytes are those of a typical home and pack.
STAND_IN_HOME = "/Users/someone"
STAND_IN_PACK = "http://127.0.0.1:65535/pack"
STAND_IN_TIME = "2026-01-01T00:00:00.000000000Z"
# Read answers fill a byte budget per page with the real paths, before the
# runner normalises them, so a shorter temporary path fits more rows on the
# first page. Each home sits at a path of this many characters on every
# machine (macOS and Linux temporary folders differ in length).
HOME_PATH_CHARS = 64
# Steps that only move folders and write history: one `npx` call is a bug.
NO_NPX_STEPS = {"cli.park", "cli.unpark", "mcp.park", "mcp.unpark", "mcp.undo",
                "mcp.turn_off_confirm", "mcp.turn_off_restore", "mcp.turn_on", "mcp.set_mode",
                "mcp.set_mode_undo", "mcp.split", "mcp.split_restore", "mcp.fix", "mcp.fix_undo",
                "mcp.set_review", "mcp.set_review_undo", "mcp.remove_lookup", "mcp.remove_preview",
                "mcp.remove_restore", "mcp.pack_preview"}
TIMESTAMP = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)")


def make_home(home, now):
    """The realistic home (seeded, so scan cost and answer bytes are the same
    on every run) and the two headers Fix repairs. Returns the home's truth."""
    truth = realistic_home.build(home, now)
    for name in FIX_SKILLS:
        folder = home / ".agents/skills" / name
        folder.mkdir(parents=True)
        (folder / "SKILL.md").write_text(
            f"---\nname: {name}\ndescription: Use when: the user asks: for things\n---\n\nBody.\n")
    truth["skills"] += len(FIX_SKILLS)
    truth["broken"] += FIX_SKILLS
    return truth


class Normaliser:
    """Replaces what belongs to one run (the home path, the pack URL and
    times, whose width varies) with the stand-ins, so answer bytes do not
    depend on the temp path, the server port or the clock."""

    def __init__(self, home, source):
        pairs = {str(home): STAND_IN_HOME, str(home.resolve()): STAND_IN_HOME}
        # Deployment ids carry the folder path percent-encoded.
        pairs |= {urllib.parse.quote(old, safe=""): urllib.parse.quote(new, safe="")
                  for old, new in pairs.items()}
        self.pairs = sorted(pairs.items(), key=lambda pair: len(pair[0]), reverse=True)
        self.pairs.insert(0, (source.removesuffix(".git"), STAND_IN_PACK))
        self.run_folder = home.parent.name

    def __call__(self, text):
        for old, new in self.pairs:
            text = text.replace(old, new)
        if self.run_folder in text:
            sys.exit(f"an answer still names the temporary folder {self.run_folder}, so its "
                     f"size would depend on the temp path; normalise that form too:\n{text[:800]}")
        return TIMESTAMP.sub(STAND_IN_TIME, text)


def model_view(result):
    """What Claude Code, VS Code and Codex direct calls give the model:
    `structuredContent` as compact JSON, or the text block on an error (as
    Claude Code does) or when there is no structured copy."""
    if result.get("isError") or result.get("structuredContent") is None:
        return "".join(c.get("text", "") for c in result.get("content", []))
    return json.dumps(result["structuredContent"], separators=(",", ":"), ensure_ascii=False)


def journal_rows(home):
    """Rows in the journal under the scope's `history_root`."""
    db = home / ".skill-studio/history/events.sqlite3"
    if not db.exists():
        return 0
    with sqlite3.connect(f"file:{db}?mode=ro", uri=True) as conn:
        return conn.execute("SELECT COUNT(*) FROM events").fetchone()[0]


def event_ids(envelope):
    data = envelope.get("data") or {}
    ids = data.get("event_ids") or [data.get("event_id") or envelope.get("event_id")]
    ids = [i for i in ids if i]
    if not ids:
        sys.exit(f"no event id in {json.dumps(envelope)[:400]}")
    return ids


def repaired(envelope):
    """Stops the run unless Fix repaired the header, so a Fix that finds
    nothing cannot pass the check with fewer events and bytes."""
    data = envelope.get("data", envelope)
    if "changed" in data:  # schema 2 `fix`
        if data.get("left") or data.get("failed"):
            sys.exit(f"fix did not repair the header: {json.dumps(data)[:800]}")
    elif not data["applied"] or data["unrepaired"]:
        sys.exit(f"fix did not repair the header: {json.dumps(data)[:800]}")
    return envelope


class Mcp:
    """One `skill-studio mcp` over stdio for a whole run, as an agent keeps it."""

    def __init__(self, cli, env):
        self.proc = subprocess.Popen([str(cli), "mcp"], stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env)
        self.lines = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()
        # Three-digit ids, so the id adds the same bytes to every answer.
        self.next_id = 100
        self.init, _ = self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                                   "clientInfo": {"name": "perf-flows", "version": "1"}})
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def _read(self):
        for line in self.proc.stdout:
            self.lines.put(line)
        self.lines.put(b"")

    def _send(self, message):
        self.proc.stdin.write(json.dumps(message).encode() + b"\n")
        self.proc.stdin.flush()

    def request(self, method, params):
        """The result, and the response line exactly as the server wrote it
        (without its newline): what the calling agent receives."""
        self.next_id += 1
        self._send({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params})
        while True:
            line = self.lines.get(timeout=300)
            if not line:
                sys.exit("skill-studio mcp closed its output")
            message = json.loads(line)
            if message.get("id") == self.next_id:
                if "error" in message:
                    sys.exit(f"MCP {method}: {message['error']}")
                return message["result"], line.rstrip(b"\r\n")

    def close(self):
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()


class Run:
    """One temporary home with filler skills and a wrapper that logs each npx call."""

    def __init__(self, cli, root, index, names, source, env, log, now):
        self.binary, self.env, self.log, self.names = cli, env, log, names
        self.home = root / f"home-{index:02d}"
        self.home.mkdir()
        self.truth = make_home(self.home, now)
        self.skills = self.truth["skills"] + len(names)
        pw.warm_cache(self.home, root / "warm-template", env)
        self.normalise = Normaliser(self.home, source)
        self.samples = {}

    def prepare_cleanup(self, source):
        self.cli_json(["pack", "add", source, *[f for n in self.names for f in ("--skill", n)]])
        pw.write_lock_rows(self.home, self.names, source, pw.skills_folder_hashes(self.home, self.names))

    def mcp_packs(self, server, root, source, revision, tools):
        tool, key = ("install", "pack") if "install" in tools else ("pack_add", "source")
        args = {key: source, "skills": self.names}
        preview = self.mcp(server, "pack_preview", tool, {**args, "dry_run": True})
        folders = [self.home / ".agents/skills" / name for name in self.names]
        planned = preview.get("changed", preview.get("data", {}).get("steps", []))
        if (sorted(row["skill"] for row in planned) != sorted(self.names)
                or any(folder.exists() for folder in folders)
                or self.samples["mcp.pack_preview"]["journal_events"]):
            sys.exit(f"pack preview did not plan every skill without writing: {preview}")
        self.mcp(server, "pack_install", tool, args)
        pw.write_lock_rows(self.home, self.names, source, pw.skills_folder_hashes(self.home, self.names))
        pw.bump_pack(root, self.names, revision)
        self.mcp(server, "pack_update", "update", {"pack": source})
        for folder in folders:
            if f"Revision {revision}." not in (folder / "SKILL.md").read_text():
                sys.exit(f"pack update did not install revision {revision} in {folder}")

    def mcp_tidy(self, server):
        """"Tidy up my skills", start to finish: park every unused skill and
        every extra copy, then undo it. Stops the run unless the job suite's
        own check passes and Undo brought every folder and link back."""
        projects = self.truth["projects"]
        start = jobs.snapshot(self.home, projects)
        found = self.mcp(server, "tidy_overview", "overview", {})
        listed = self.mcp(server, "tidy_unused", "skills", {"unused": 30, "fields": ["name"]})
        unused = [row["name"] for row in listed["skills"]]
        copies = found["duplicate"].get("call", {}).get("args", {}).get("skills", [])
        if len(unused) != listed["count"] or len(copies) != found["duplicate"]["total"]:
            sys.exit(f"the unused skills and extra copies did not fit one answer: {json.dumps(found)[:800]}")
        parked = self.mcp(server, "tidy_park", "park", {"skills": unused + copies})
        end = jobs.snapshot(self.home, projects)
        score = jobs.score_tidy(start, end, self.truth)
        if not score["success"]:
            sys.exit(f"the tidy-up failed its check: {score} {json.dumps(parked)[:800]}")
        self.mcp(server, "tidy_undo", "undo", {"handle": parked["undo"]})
        if jobs.snapshot(self.home, projects) != start:
            sys.exit("undoing the tidy-up did not bring every folder and link back")

    def cli_json(self, args):
        done = subprocess.run([str(self.binary), *args, "--home", str(self.home), "--json"],
                              env=self.env, capture_output=True, check=False)
        try:
            envelope = json.loads(done.stdout)
        except json.JSONDecodeError:
            sys.exit(f"{' '.join(args)} printed no JSON:\n{done.stdout!r}\n{done.stderr!r}")
        # A compact answer has no status: it exits 0 when it is complete.
        failed = envelope["status"] != "ok" if "operation" in envelope else done.returncode != 0
        if failed:
            sys.exit(f"{' '.join(args)} exited {done.returncode}: {json.dumps(envelope)[:1600]}")
        return envelope, done.stdout

    def deployment(self, skill):
        envelope, _ = self.cli_json(["scan", "--skill", skill])
        ids = [d["id"] for s in envelope["data"]["skills"] if s["name"] == skill
               for d in s["deployments"] if d["root"]["kind"]["kind"] == "universal"
               and d["root"]["scope"]["scope"] == "global"]
        if not ids:
            sys.exit(f"{skill} has no copy in the shared folder")
        return ids[0]

    def size(self, text):
        return len(self.normalise(text).encode())

    def measure(self, step, call):
        """Times `call`, which returns (envelope, answer bytes as sent, and
        for MCP the text the model sees), and records its npx calls, journal
        rows and normalised answer sizes."""
        self.log.write_text("")
        before = journal_rows(self.home)
        start = time.perf_counter()
        envelope, raw, *model = call()
        elapsed = (time.perf_counter() - start) * 1000
        npx_calls = len([l for l in self.log.read_text().splitlines() if l.strip()])
        if step in NO_NPX_STEPS and npx_calls:
            sys.exit(f"{step} ran npx {npx_calls} time(s); it should run none")
        self.samples[step] = {
            "ms": round(elapsed, 1),
            "npx_calls": npx_calls,
            "journal_events": journal_rows(self.home) - before,
            "answer_bytes": self.size(raw.decode()),
            **({"model_bytes": self.size(model[0])} if model else {}),
        }
        return envelope

    def connect(self, server):
        """What an agent pays before its first call: the tool definitions
        (the `tools` list as compact JSON) and the server instructions."""
        start = time.perf_counter()
        result, _ = server.request("tools/list", {})
        elapsed = (time.perf_counter() - start) * 1000
        tools = json.dumps(result["tools"], separators=(",", ":"), ensure_ascii=False)
        self.tool_names = {tool["name"] for tool in result["tools"]}
        remove = next(tool for tool in result["tools"] if tool["name"] == "remove")
        self.remove_by_ref = "skills" in remove["inputSchema"]["properties"]
        self.samples["mcp.connect"] = {
            "ms": round(elapsed, 1),
            "tools": len(result["tools"]),
            "tools_list_bytes": self.size(tools),
            "instructions_bytes": len((server.init.get("instructions") or "").encode()),
        }

    def cli(self, step, args):
        return self.measure(f"cli.{step}", lambda: self.cli_json(args))

    def mcp(self, server, step, tool, arguments):
        def call():
            result, raw = server.request("tools/call", {"name": tool, "arguments": arguments})
            if result.get("isError"):
                sys.exit(f"MCP {tool} failed: {json.dumps(result)[:800]}")
            envelope = result.get("structuredContent")
            if envelope is None:
                envelope = json.loads("".join(c.get("text", "") for c in result["content"]))
            return envelope, raw, model_view(result)
        return self.measure(f"mcp.{step}", call)

    def cli_steps(self):
        a, b, c, d = self.names[:4]
        # The reads an agent starts a tidy-up with (issue #833).
        self.cli("status", ["status"])
        self.cli("show", ["show", a])
        self.cli("library", ["library"])
        self.cli("diagnose", ["diagnose"])
        self.cli("diagnose_counts", ["diagnose", "--limit", "0", "--count-by", "kind"])
        out = self.cli("remove", ["remove", a])
        self.cli("remove_restore", ["restore", "--event-id", event_ids(out)[0]])
        self.cli("turn_off_check", ["turn-off", b, "--agent", "codex", "--check"])
        out = self.cli("turn_off_confirm", ["turn-off", b, "--agent", "codex", "--confirm"])
        self.cli("turn_off_restore", ["restore", "--event-id", event_ids(out)[0]])
        out = self.cli("split", ["split", "--deployment-id", self.deployment(c),
                                 "--harness", "claude-code", "--harness", "codex"])
        self.cli("split_restore", ["restore", "--event-id", event_ids(out)[0]])
        repaired(self.cli("fix", ["fix", "--skill", "broken-yaml-cli"]))
        self.cli("invocation_check", ["invocation", d])
        out = self.cli("invocation_set", ["invocation", d, "--manual"])
        self.cli("invocation_restore", ["restore", "--event-id", event_ids(out)[0]])
        self.cli("park", ["park", a])
        self.cli("unpark", ["unpark", a])

    def mcp_remove(self, server, name):
        args = {"name": name}
        if not self.remove_by_ref:
            args["detail"] = "full"
        skill = self.mcp(server, "remove_lookup", "skill", args)
        shared = next(copy for copy in skill["copies"] if copy["where"] == "global")
        if self.remove_by_ref:
            target = {"skills": [shared["ref"]]}
            self.mcp(server, "remove_preview", "remove", {**target, "dry_run": True})
            out = self.mcp(server, "remove", "remove", target)
            self.mcp(server, "remove_restore", "undo", {"handle": out["undo"]})
        else:
            out = self.mcp(server, "remove", "remove", {"deployment_id": shared["id"]})
            self.mcp(server, "remove_restore", "restore_event", {"event_id": event_ids(out)[0]})

    def mcp_steps(self, server):
        a, b, c, d = self.names[4:8]
        self.connect(server)
        self.mcp_remove(server, a)
        if "turn_off" in self.tool_names:
            out = self.mcp(server, "turn_off_confirm", "turn_off", {"skills": [b], "agent": "codex"})
            self.mcp(server, "turn_off_restore", "undo", {"handle": out["undo"]})
            # Turning it back on is the other way back; set it up unmeasured.
            server.request("tools/call", {"name": "turn_off", "arguments": {"skills": [b], "agent": "codex"}})
            self.mcp(server, "turn_on", "turn_on", {"skills": [b], "agent": "codex"})
        else:
            # Before schema 2 `turn_off`: a check, a confirmed call, restore_event.
            dep = self.deployment(b)
            self.mcp(server, "turn_off_check", "turn_off_check", {"deployment_id": dep, "agent": "codex"})
            out = self.mcp(server, "turn_off_confirm", "turn_off_for_agent",
                           {"deployment_id": dep, "agent": "codex", "confirmed": True})
            self.mcp(server, "turn_off_restore", "restore_event", {"event_id": event_ids(out)[0]})
        if "set_review" in self.tool_names:
            # Schema 2 split gives every reader its own copy; fix and
            # set_review answer with one undo handle.
            out = self.mcp(server, "split", "split", {"skills": [c]})
            self.mcp(server, "split_restore", "undo", {"handle": out["undo"]})
            out = repaired(self.mcp(server, "fix", "fix", {"skills": ["broken-yaml-mcp"]}))
            self.mcp(server, "fix_undo", "undo", {"handle": out["undo"]})
            out = self.mcp(server, "set_review", "set_review", {"skills": [d], "date": "2027-01-01"})
            self.mcp(server, "set_review_undo", "undo", {"handle": out["undo"]})
        else:
            out = self.mcp(server, "split", "split", {"deployment_id": self.deployment(c),
                                                      "harnesses": ["claude-code", "codex"]})
            self.mcp(server, "split_restore", "restore_event", {"event_id": event_ids(out)[0]})
            repaired(self.mcp(server, "fix", "fix", {"skill": "broken-yaml-mcp"}))
        if "set_mode" in self.tool_names:
            out = self.mcp(server, "set_mode", "set_mode", {"skills": [d], "mode": "manual"})
            self.mcp(server, "set_mode_undo", "undo", {"handle": out["undo"]})
        else:
            # Before `set_mode`, `invocation` checked and set the mode.
            self.mcp(server, "invocation_check", "invocation", {"skill": d})
            out = self.mcp(server, "invocation_set", "invocation", {"skill": d, "policy": "user-only"})
            self.mcp(server, "invocation_restore", "restore_event", {"event_id": event_ids(out)[0]})
        # Before schema 2 `undo`, unpark was the way to undo a park.
        self.mcp(server, "park", "park", {"skills": [a]})
        out = self.mcp(server, "unpark", "unpark", {"skills": [a]})
        if "undo" in self.tool_names:
            self.mcp(server, "undo", "undo", {"handle": out["undo"]})


def p95(samples):
    ordered = sorted(samples)
    return ordered[math.ceil(len(ordered) * 0.95) - 1]


def summarise(runs):
    """Splits per-run samples into deterministic metrics (every count and
    size a step records: the highest value seen, and every value when runs
    disagree) and timings."""
    deterministic, varies, timings = {}, {}, {}
    for step in runs[0]:
        for metric in (m for m in runs[0][step] if m != "ms"):
            values = sorted({run[step][metric] for run in runs})
            deterministic[f"{step}.{metric}"] = values[-1]
            if len(values) > 1:
                varies[f"{step}.{metric}"] = values
        ms = [run[step]["ms"] for run in runs]
        timings[step] = {"median_ms": statistics.median(ms), "p95_ms": p95(ms), "samples_ms": ms}
    return deterministic, varies, timings


def regressions(baseline, current):
    """Every baseline metric that is higher now, or no longer measured (new
    is None), as (metric, old, new). A metric the baseline lacks is not one."""
    return [(metric, old, current.get(metric)) for metric, old in sorted(baseline.items())
            if metric not in current or current[metric] > old]


def markdown(result):
    lines = [f"{result['label']}: {result['home_skills']} skills and {realistic_home.PROJECTS} "
             f"projects in the home (the realistic home, 2 with broken YAML for Fix, {PACK_SKILLS} "
             f"from one local pack), {result['runs']} runs, {result['skills_cli']}, {result['machine']}.", ""]
    det = result["deterministic"]
    if "mcp.connect.tools" in det:
        defs, notes = det["mcp.connect.tools_list_bytes"], det["mcp.connect.instructions_bytes"]
        lines += [f"MCP connect: {det['mcp.connect.tools']} tools, `tools/list` {defs:,} bytes "
                  f"(~{defs // 4:,} tokens), instructions {notes:,} bytes (~{notes // 4:,} tokens).", ""]
    lines += ["| Step | `npx` calls | Journal events | Model bytes | Model tokens (estimate) | "
              "Whole answer bytes | Median | p95 |",
              "| --- | --: | --: | --: | --: | --: | --: | --: |"]
    for step, timing in result["timings"].items():
        if step == "mcp.connect":
            continue
        size = det[f"{step}.answer_bytes"]
        # The model reads the CLI's stdout whole.
        seen = det.get(f"{step}.model_bytes", size)
        lines.append(f"| {step} | {det[f'{step}.npx_calls']} | {det[f'{step}.journal_events']} | "
                     f"{seen:,} | ~{seen // 4:,} | {size:,} | {timing['median_ms']:,.0f} ms | "
                     f"{timing['p95_ms']:,.0f} ms |")
    lines += ["", "Model bytes are what the model reads: for MCP the `structuredContent` as compact "
              "JSON (Claude Code, VS Code, Codex direct calls; the text block on an error), for the "
              "CLI its raw `--json` stdout. Whole answer bytes are the whole MCP `tools/call` "
              "response line, the most a model can read (Codex code mode, ChatGPT Apps read both "
              "copies). Tokens are an estimate: bytes / 4. Sizes are counted with the temporary "
              f"home path, pack URL and times replaced by a fixed home (`{STAND_IN_HOME}`), URL and time."]
    if result["varies"]:
        lines += ["", "Differed between runs (the table shows the highest): " +
                  ", ".join(f"{m} {v}" for m, v in result["varies"].items())]
    return "\n".join(lines) + "\n"


def compare_timings(earlier, result):
    if not result.get("fixture_version") or result["fixture_version"] != earlier.get("fixture_version"):
        return "CLI/MCP timings skipped: the fixture versions differ or are missing."
    lines = ["", f"Timings against {earlier.get('label')} (reported, never a failure):", "",
             "| Step | Median before → now | Change | p95 before → now | Change |",
             "| --- | --: | --: | --: | --: |"]

    def cell(was, now):
        change = f"{(now - was) / was * 100:+.0f}%" if was else "-"
        return f"{was:,.0f} → {now:,.0f} ms | {change}"

    for step, now in result["timings"].items():
        was = earlier.get("timings", {}).get(step)
        if was is None:
            lines.append(f"| {step} | {now['median_ms']:,.0f} ms | new | {now['p95_ms']:,.0f} ms | new |")
            continue
        lines.append(f"| {step} | {cell(was['median_ms'], now['median_ms'])} | "
                     f"{cell(was['p95_ms'], now['p95_ms'])} |")
    return "\n".join(lines)


def measure(cli, runs):
    # Under /tmp, not $TMPDIR: macOS's is 50 characters long, and a long home
    # path breaks `npx` (Unix socket paths are limited to about 100 bytes).
    with tempfile.TemporaryDirectory(prefix="skill-studio-flows-", dir="/tmp") as tmp:
        real = Path(tmp).resolve()
        padding = HOME_PATH_CHARS - len(f"{real}/") - len("/home-00")
        if padding < 1:
            sys.exit(f"the temporary folder {real} is too long for a {HOME_PATH_CHARS}-character home path")
        root = real / ("p" * padding)
        root.mkdir()
        names = pw.make_pack(root, PACK_SKILLS)
        server, base = pw.serve_git(root / "srv")
        source = f"{base}/pack.git"
        log = root / "npx.log"
        pw.npx_wrapper(root / "bin", log)
        env = pw.clean_env(root / "unused-home")
        env.update(PATH=f"{root / 'bin'}{os.pathsep}{env['PATH']}", SKILL_STUDIO_TELEMETRY="0")
        samples, now = [], datetime.datetime.now(datetime.timezone.utc)
        try:
            for index in range(runs):
                run = Run(cli, root, index, names, source, env, log, now)
                run.prepare_cleanup(source)
                run.cli_steps()
                mcp = Mcp(cli, {**env, "HOME": str(run.home), "SKILL_STUDIO_HOME": str(run.home)})
                try:
                    run.mcp_steps(mcp)
                finally:
                    mcp.close()
                # A fresh home keeps the cleanup flows' files and history unchanged.
                pack = Run(cli, root, index + runs, names, source, env, log, now)
                mcp = Mcp(cli, {**env, "HOME": str(pack.home), "SKILL_STUDIO_HOME": str(pack.home)})
                try:
                    if "undo" in run.tool_names:
                        pack.mcp_tidy(mcp)
                    pack.mcp_packs(mcp, root, source, index + 1, run.tool_names)
                finally:
                    mcp.close()
                samples.append({**run.samples, **pack.samples})
                home_skills = run.skills
                print(f"run {index + 1}/{runs} done", file=sys.stderr, flush=True)
        finally:
            server.shutdown()
    return samples, home_skills


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cli", type=Path, help="built skill-studio CLI")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--label", help="what the CLI was built from, such as a commit SHA")
    parser.add_argument("--out", type=Path, default=REPO / "target/perf-flows/flows.json")
    parser.add_argument("--baseline", type=Path, default=BASELINE)
    parser.add_argument("--check", action="store_true",
                        help="exit 1 when a deterministic metric is higher than the baseline")
    parser.add_argument("--compare", type=Path, help="an earlier results JSON to compare timings with")
    parser.add_argument("--update-baseline", action="store_true",
                        help="write this run's deterministic metrics as the baseline")
    parser.add_argument("--from-results", type=Path,
                        help="check or compare a saved results JSON instead of measuring")
    args = parser.parse_args()
    if args.check and args.update_baseline:
        parser.error("--check compares with the baseline that --update-baseline would replace; pick one")
    if not args.from_results and not (args.cli and args.label):
        parser.error("--cli and --label are needed to measure (or pass --from-results)")

    if args.from_results:
        result = json.loads(args.from_results.read_text())
    else:
        started = time.monotonic()
        runs, home_skills = measure(args.cli.resolve(), args.runs)
        deterministic, varies, timings = summarise(runs)
        result = {
            "label": args.label, "runs": args.runs, "skills_cli": pw.SKILLS_CLI,
            "cli": str(args.cli),
            "machine": f"{platform.system()} {platform.release()} {platform.machine()}",
            "fixture_version": FIXTURE_VERSION,
            "home_skills": home_skills, "home_projects": realistic_home.PROJECTS,
            "duration_s": round(time.monotonic() - started, 1),
            "deterministic": deterministic, "varies": varies, "timings": timings,
            "samples": runs,
        }
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(result, indent=2) + "\n")
        args.out.with_suffix(".md").write_text(markdown(result))
        print(markdown(result))
        print(f"{result['duration_s']} s; JSON: {args.out}")

    if args.compare:
        print(compare_timings(json.loads(args.compare.read_text()), result))
    if args.update_baseline:
        if not result.get("fixture_version"):
            parser.error("Cannot update the baseline from results without a fixture version.")
        args.baseline.write_text(json.dumps(
            {"label": result["label"], "skills_cli": result["skills_cli"],
             "fixture_version": result["fixture_version"], "home_skills": result["home_skills"], "metrics": result["deterministic"]},
            indent=2) + "\n")
        print(f"wrote {args.baseline}")
    if args.check:
        saved = json.loads(args.baseline.read_text())
        if not result.get("fixture_version") or result["fixture_version"] != saved.get("fixture_version"):
            print("Cannot check deterministic costs: the fixture versions differ or are missing. Measure a matching baseline.")
            return 1
        baseline = saved["metrics"]
        worse = regressions(baseline, result["deterministic"])
        missing = sorted(set(result["deterministic"]) - set(baseline))
        if missing:
            print("not in the baseline (not checked): " + ", ".join(missing))
        for metric, old, new in worse:
            print(f"REGRESSION {metric}: {old} -> {'not measured' if new is None else new}")
        if worse:
            print(f"{len(worse)} deterministic metric(s) went up or were not measured. If that "
                  "is intended, run with --update-baseline and give the reason in the PR.")
            return 1
        print(f"check passed: no deterministic metric is above {args.baseline.name}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
