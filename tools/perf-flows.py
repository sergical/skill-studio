"""Cleanup-flow costs: remove, turn off for one agent, split, fix and set
invocation, each with its undo, through the built CLI and `skill-studio mcp`,
with the real `npx skills` and a local pack in a temporary home.

    cargo build --workspace --all-features --bins
    python3 tools/perf-flows.py --cli target/debug/skill-studio --label "$(git rev-parse --short HEAD)" --check

For each step it records `npx` calls, journal events written and answer bytes
(the `deterministic` metrics, the same on every run) and wall time (median
and p95, the `timings`). `--check` exits 1 when a deterministic metric is
higher than `docs/perf/flows-baseline.json`. `--compare <earlier JSON>`
prints the timing change and never fails. See docs/perf/README.md.
"""
import argparse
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

# perf:baseline's middle fixture: between a new user's 20 and the owner's 529
# skills, and large enough that the scan each command runs shows in its time.
FILLER_SKILLS = 378
FILLER_ROOTS = [(".agents/skills", 240), (".claude/skills", 90), (".codex/skills", 48)]
# The pack: the CLI steps use the first four skills, the MCP steps the last four.
PACK_SKILLS = 8
METRICS = ("npx_calls", "journal_events", "answer_bytes")
# Answers name the home and the pack; these stand in for the temp path and
# the loopback URL, so answer bytes are those of a typical home and pack.
STAND_IN_HOME = "/Users/someone"
STAND_IN_PACK = "http://127.0.0.1:65535/pack"
STAND_IN_TIME = "2026-01-01T00:00:00.000000000Z"
TIMESTAMP = re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)")


def make_home(home):
    """Hand-made filler skills with fixed names and bodies, so scan cost and
    answer bytes are the same on every run."""
    index = 0
    for root, count in FILLER_ROOTS:
        for _ in range(count):
            name = f"filler-skill-{index:03d}"
            folder = home / root / name
            folder.mkdir(parents=True)
            words = " ".join(["Covers one part of the everyday work."] * (1 + index % 4))
            (folder / "SKILL.md").write_text(
                f"---\nname: {name}\ndescription: Use for filler task {index}. {words}\n---\n\n"
                f"# {name}\n\n1. Read the request.\n2. Do the work.\n3. Report back.\n")
            index += 1
    for name in ("broken-yaml-cli", "broken-yaml-mcp"):
        folder = home / ".agents/skills" / name
        folder.mkdir(parents=True)
        (folder / "SKILL.md").write_text(
            f"---\nname: {name}\ndescription: Use when: the user asks: for things\n---\n\nBody.\n")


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
    data = envelope["data"]
    if not data["applied"] or data["unrepaired"]:
        sys.exit(f"fix did not repair the header: {json.dumps(data)[:800]}")


class Mcp:
    """One `skill-studio mcp` over stdio for a whole run, as an agent keeps it."""

    def __init__(self, cli, env):
        self.proc = subprocess.Popen([str(cli), "mcp"], stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env)
        self.lines = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()
        # Three-digit ids, so the id adds the same bytes to every answer.
        self.next_id = 100
        self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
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
    """One temporary home: filler skills, the pack added and tracked, and an
    `npx` wrapper that logs each call."""

    def __init__(self, cli, root, index, names, source, env, log):
        self.binary, self.env, self.log, self.names = cli, env, log, names
        self.home = root / f"home-{index}"
        self.home.mkdir()
        make_home(self.home)
        pw.warm_cache(self.home, root / "warm-template", env)
        self.cli_json(["pack", "add", source, *[f for n in names for f in ("--skill", n)]])
        pw.write_lock_rows(self.home, names, source, pw.skills_folder_hashes(self.home, names))
        self.normalise = Normaliser(self.home, source)
        self.samples = {}

    def cli_json(self, args):
        done = subprocess.run([str(self.binary), *args, "--home", str(self.home), "--json"],
                              env=self.env, capture_output=True, check=False)
        try:
            envelope = json.loads(done.stdout)
        except json.JSONDecodeError:
            sys.exit(f"{' '.join(args)} printed no JSON:\n{done.stdout!r}\n{done.stderr!r}")
        if envelope.get("status") != "ok":
            sys.exit(f"{' '.join(args)} ended with status {envelope.get('status')}: "
                     f"{json.dumps(envelope)[:800]}")
        return envelope, done.stdout

    def deployment(self, skill):
        envelope, _ = self.cli_json(["scan", "--skill", skill])
        ids = [d["id"] for s in envelope["data"]["skills"] if s["name"] == skill
               for d in s["deployments"] if d["root"]["kind"]["kind"] == "universal"
               and d["root"]["scope"]["scope"] == "global"]
        if not ids:
            sys.exit(f"{skill} has no copy in the shared folder")
        return ids[0]

    def measure(self, step, call):
        """Times `call`, which returns (envelope, answer bytes as sent), and
        records its npx calls, journal rows and normalised answer size."""
        self.log.write_text("")
        before = journal_rows(self.home)
        start = time.perf_counter()
        envelope, raw = call()
        elapsed = (time.perf_counter() - start) * 1000
        self.samples[step] = {
            "ms": round(elapsed, 1),
            "npx_calls": len([l for l in self.log.read_text().splitlines() if l.strip()]),
            "journal_events": journal_rows(self.home) - before,
            "answer_bytes": len(self.normalise(raw.decode()).encode()),
        }
        return envelope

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
            return envelope, raw
        return self.measure(f"mcp.{step}", call)

    def cli_steps(self):
        a, b, c, d = self.names[:4]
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

    def mcp_steps(self, server):
        a, b, c, d = self.names[4:8]
        out = self.mcp(server, "remove", "remove", {"deployment_id": self.deployment(a)})
        self.mcp(server, "remove_restore", "restore_event", {"event_id": event_ids(out)[0]})
        dep = self.deployment(b)
        self.mcp(server, "turn_off_check", "turn_off_check", {"deployment_id": dep, "agent": "codex"})
        out = self.mcp(server, "turn_off_confirm", "turn_off_for_agent",
                       {"deployment_id": dep, "agent": "codex", "confirmed": True})
        self.mcp(server, "turn_off_restore", "restore_event", {"event_id": event_ids(out)[0]})
        out = self.mcp(server, "split", "split", {"deployment_id": self.deployment(c),
                                                  "harnesses": ["claude-code", "codex"]})
        self.mcp(server, "split_restore", "restore_event", {"event_id": event_ids(out)[0]})
        repaired(self.mcp(server, "fix", "fix", {"skill": "broken-yaml-mcp"}))
        self.mcp(server, "invocation_check", "invocation", {"skill": d})
        out = self.mcp(server, "invocation_set", "invocation", {"skill": d, "policy": "user-only"})
        self.mcp(server, "invocation_restore", "restore_event", {"event_id": event_ids(out)[0]})


def p95(samples):
    ordered = sorted(samples)
    return ordered[math.ceil(len(ordered) * 0.95) - 1]


def summarise(runs):
    """Splits per-run samples into deterministic metrics (the highest value
    seen, and every value when runs disagree) and timings."""
    deterministic, varies, timings = {}, {}, {}
    for step in runs[0]:
        for metric in METRICS:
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
    lines = [f"{result['label']}: {result['home_skills']} skills in the home "
             f"({FILLER_SKILLS} filler, 2 with broken YAML, {PACK_SKILLS} from one local pack), "
             f"{result['runs']} runs, {result['skills_cli']}, {result['machine']}.", "",
             "| Step | `npx` calls | Journal events | Answer bytes | Tokens (estimate) | Median | p95 |",
             "| --- | --: | --: | --: | --: | --: | --: |"]
    det = result["deterministic"]
    for step, timing in result["timings"].items():
        size = det[f"{step}.answer_bytes"]
        lines.append(f"| {step} | {det[f'{step}.npx_calls']} | {det[f'{step}.journal_events']} | "
                     f"{size:,} | ~{size // 4:,} | {timing['median_ms']:,.0f} ms | "
                     f"{timing['p95_ms']:,.0f} ms |")
    lines += ["", "Tokens are an estimate: answer bytes / 4. Answer bytes count the CLI's raw "
              "`--json` stdout and the whole MCP `tools/call` response line the server writes, "
              "with the temporary home path, pack URL and times replaced by a fixed home "
              f"(`{STAND_IN_HOME}`), URL and time."]
    if result["varies"]:
        lines += ["", "Differed between runs (the table shows the highest): " +
                  ", ".join(f"{m} {v}" for m, v in result["varies"].items())]
    return "\n".join(lines) + "\n"


def compare_timings(earlier, result):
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
    with tempfile.TemporaryDirectory(prefix="skill-studio-flows-") as tmp:
        root = Path(tmp)
        names = pw.make_pack(root, PACK_SKILLS)
        server, base = pw.serve_git(root / "srv")
        source = f"{base}/pack.git"
        log = root / "npx.log"
        pw.npx_wrapper(root / "bin", log)
        env = pw.clean_env(root / "unused-home")
        env.update(PATH=f"{root / 'bin'}{os.pathsep}{env['PATH']}", SKILL_STUDIO_TELEMETRY="0")
        samples = []
        try:
            for index in range(runs):
                run = Run(cli, root, index, names, source, env, log)
                run.cli_steps()
                mcp = Mcp(cli, {**env, "HOME": str(run.home), "SKILL_STUDIO_HOME": str(run.home)})
                try:
                    run.mcp_steps(mcp)
                finally:
                    mcp.close()
                samples.append(run.samples)
                print(f"run {index + 1}/{runs} done", file=sys.stderr, flush=True)
        finally:
            server.shutdown()
    return samples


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
        runs = measure(args.cli.resolve(), args.runs)
        deterministic, varies, timings = summarise(runs)
        result = {
            "label": args.label, "runs": args.runs, "skills_cli": pw.SKILLS_CLI,
            "cli": str(args.cli),
            "machine": f"{platform.system()} {platform.release()} {platform.machine()}",
            "home_skills": FILLER_SKILLS + 2 + PACK_SKILLS,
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
        args.baseline.write_text(json.dumps(
            {"label": result["label"], "skills_cli": result["skills_cli"],
             "home_skills": result["home_skills"], "metrics": result["deterministic"]},
            indent=2) + "\n")
        print(f"wrote {args.baseline}")
    if args.check:
        baseline = json.loads(args.baseline.read_text())["metrics"]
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
