"""Record the homepage examples with the release CLI and MCP server in a disposable home."""
import argparse
import hashlib
from collections import Counter
import json
import random
import subprocess
import tempfile
from datetime import datetime, timezone
from pathlib import Path
from urllib.parse import quote

import answer_contracts
from bench import require_build, source_revision
import fixture

REPO = Path(__file__).resolve().parents[2]
BIN = REPO / "target/release"
OUTPUT = REPO / "packages/marketing/src/data/homepage-examples.json"
NAMES = ("writing-skills", "deploy-preview", "release-notes", "motion")


def make_home(home, now):
    rng = random.Random(455)
    shared = home / ".agents/skills"
    claude = home / ".claude/skills"
    claude.mkdir(parents=True)
    for name in NAMES:
        folder = shared / name
        folder.mkdir(parents=True)
        body = fixture.skill_md(name, False, rng)
        if name == "motion":
            body = body.replace("description: Use when", "description: Use when: the request says")
        (folder / "SKILL.md").write_text(body)
        (claude / name).symlink_to(folder)
    session = fixture.Session("claude", fixture.uid(rng), "demo", 1,
                              [fixture.Use("writing-skills", "claude", "agent", 1)])
    fixture.write_claude(home, [session], fixture.Clock(now, rng), rng)


def budget_example(home, cli):
    # The same equal-width inputs as the interactive calculator: 20 ASCII
    # characters per name, 240 per description, and a million-token window.
    count = 215
    root = home / ".agents/skills"
    root.mkdir(parents=True)
    claude = home / ".claude/skills"
    claude.mkdir(parents=True)
    codex = home / ".codex"
    codex.mkdir()
    (codex / "config.toml").write_text("model_context_window = 1000000\n")
    for i in range(count):
        name = f"example-skill-{i:06}"
        folder = root / name
        folder.mkdir()
        (claude / name).symlink_to(folder)
        (folder / "SKILL.md").write_text(f"---\nname: {name}\ndescription: {'d' * 240}\n---\n")
    samples = {}
    for percent in (1, 2):
        raw = subprocess.check_output([cli, "listing", "--home", home, "--claude-context", "1000000",
                                       "--claude-fraction", str(percent / 100), "--limit", "10000", "--json"],
                                      env=answer_contracts.environment(home), cwd=home)
        listing = next(r for r in json.loads(raw)["data"]["listings"] if r["harness"] == "claude-code")
        states = Counter(e["state"] for e in listing["entries"])
        if sum(states.values()) != count:
            raise ValueError("listing did not cover the whole example library")
        samples[str(percent)] = {"budget": listing["budget"], "full_size": listing["full_size"], "states": dict(states)}
    raw = subprocess.check_output([cli, "listing", "--home", home, "--limit", "10000", "--json"],
                                  env=answer_contracts.environment(home), cwd=home)
    codex_listing = next(r for r in json.loads(raw)["data"]["listings"] if r["harness"] == "codex")
    codex_sample = {k: codex_listing[k] for k in ("budget", "budget_unit", "full_size", "thresholds")}
    caps = {}
    for cap in (1000, 3655, 10000):
        raw = subprocess.check_output([cli, "listing", "--home", home, "--limit", "10000",
                                       "--codex-max-tokens", str(cap), "--json"],
                                      env=answer_contracts.environment(home), cwd=home)
        result = next(r for r in json.loads(raw)["data"]["listings"] if r["harness"] == "codex")
        entries = result["entries"]
        states = Counter(e["state"] for e in entries)
        if sum(states.values()) != count:
            raise ValueError("Codex listing did not cover the example library")
        caps[str(cap)] = {"states": dict(states),
                          "shown_chars": dict(Counter(e["shown_description_chars"] for e in entries))}
    codex_sample["caps"] = caps
    return {"codex": codex_sample, "skills": count, "name_chars": len(name), "description_chars": 240,
            "context_tokens": 1000000, "samples": samples}


def record(revision):
    now = datetime.now(timezone.utc)
    cli = BIN / "skill-studio"
    report = {"build": subprocess.check_output([cli, "--perf-build-id"], text=True).strip(),
              "recorded": now.isoformat(timespec="seconds"), "cli": {}, "mcp": {}}
    require_build(report["build"], source_revision(revision))
    report["binary_sha256"] = hashlib.sha256(cli.read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory(prefix="homepage-", dir="/tmp") as temp:
        home = Path(temp).resolve() / "home"
        make_home(home, now)
        env = answer_contracts.environment(home)
        for args in (["listing"], ["sessions"], ["diagnose"], ["usage", "--days", "30"],
                     ["park", "release-notes", "deploy-preview"]):
            run = subprocess.run([cli, *args, "--home", home], env=env, cwd=home,
                                 capture_output=True, text=True, timeout=120)
            if run.returncode != 0 and not (args[0] == "diagnose" and run.returncode == 1):
                raise RuntimeError(f"{args}: exit {run.returncode}: {run.stderr}")
            report["cli"][args[0]] = {"command": " ".join(args), "exit": run.returncode,
                                      "lines": run.stdout.strip().replace(str(home), "~").splitlines()}
        # Start the MCP recording with the same skills as the CLI recording.
        subprocess.run([cli, "unpark", "release-notes", "deploy-preview", "--home", home],
                       env=env, cwd=home, check=True, capture_output=True)
        calls = [("usage", "library", {"days": 30, "fields": ["name", "uses"]}),
                 ("park", "park", {"skills": ["release-notes"]}),
                 ("unpark", "unpark", {"skills": ["release-notes"]}),
                 ("listing", "listing", {}),
                 ("diagnose", "diagnose", {"skills": ["motion"]}),
                 ("fix", "fix", {"skills": ["motion"]}),
                 ("recheck", "diagnose", {"skills": ["motion"]})]
        for key, tool, arguments in calls:
            raw = answer_contracts.mcp_call(BIN / "skill-studio-mcp", home, tool, arguments)
            envelope = answer_contracts.payload(raw, "mcp")
            # park and unpark answer in schema 2: the fields sit at the top, beside _meta.
            data = envelope["data"] if "data" in envelope else {
                k: v for k, v in envelope.items() if k not in ("_meta", "untrusted")}
            # Save the fields the cards show. Paths are made relative to the example home.
            if key == "listing":
                listing = next(row for row in data["listings"] if row["harness"] == "claude-code")
                report["listing_states"] = dict(Counter(e["state"] for e in listing["entries"]))
                data = {k: listing[k] for k in ("harness", "evidence", "budget", "budget_unit", "full_size")}
            elif key in ("diagnose", "recheck"):
                data = {"issues": [row["kind"] for row in data["issues"]]}
            report["mcp"][key] = {"tool": tool, "arguments": arguments, "data": data}
        # Readers see the fixture path as ~, regardless of the temporary directory.
        report["budget"] = budget_example(Path(temp) / "budget-home", cli)
        public = json.dumps(report, ensure_ascii=False, indent=2).replace(str(home), "~").replace(quote(str(home), safe=""), "~")
    OUTPUT.write_text(public + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", default="HEAD", help="expected product commit in the release stamp")
    record(parser.parse_args().revision)
