"""Agent read costs: the schema 2 read tools (`overview`, `skills`, `skill`,
`skill_lists`, `extras`, `usage`, `history`, `packs`, `check_updates`) against
the schema 1 calls an agent made for the same answer, through `skill-studio mcp`
on a home shaped like a real one: 90 projects, 190 skills, warning noise,
a few duplicates and broken links, and Claude Code history.

    cargo build --workspace --all-features --bins
    python3 tools/perf-agent-reads.py --cli target/debug/skill-studio [--base-cli <base build>]

Flows, each followed to the last page of its primary list. The legacy diagnosis also
embeds inventory pages which the comparison does not request:

- `overview` (schema 2) against `library` + `diagnose` (schema 1): "what
  should I tidy up?";
- `skills {unused: 30}` (schema 2) against `library {all: true}` (schema
  1): "which skills do I not use?";
- `skill_lists` against `listing`, `extras` against schema 1 `extras`,
  `usage` against `skill_usage`, `history` against `list_events`, `packs`
  against `pack_list`, and `check_updates` against `outdated` plus
  `pack_list {remote: true}` (no `gh` on PATH, so GitHub skill sources are
  not asked; `git` asks each pack's source). Schema 1 `extras` needs
  `--base-cli`: this build's MCP `extras` answers in schema 2.

The home also holds a lock file with two packs and 20 changes in history
(10 parks and 10 unparks, made with the CLI before the servers start).

For each flow it records calls, `structuredContent` bytes (compact UTF-8
JSON, what Claude Code, VS Code and Codex direct calls show the model), the
whole response line bytes, and wall time, median of `--runs` (default 5).
Both builds receive the same temporary home. All byte counts are raw, including its path.
With `--base-cli`, the schema 1 flows run on that build, the way users
reached the same answer before. See docs/perf/README.md.
"""
import argparse
import datetime
import importlib.util
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

_spec = importlib.util.spec_from_file_location("perf_flows", Path(__file__).with_name("perf-flows.py"))
perf_flows = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(perf_flows)
PROJECTS = 90
LIBRARY_SKILLS = 120  # in ~/.agents/skills, linked into Claude Code's folder
CLAUDE_SKILLS = 25  # real copies in ~/.claude/skills
CODEX_SKILLS = 15  # in ~/.codex/skills
PROJECT_SKILLS = 30  # one each in the first 30 projects
NO_NAME_SKILLS = 60  # library skills whose header has no `name:` (a warning)
DUPLICATES = 4  # identical real folders Codex sees twice
BROKEN_LINKS = 3  # Claude Code links to folders that are gone
USED_SKILLS = 70  # library skills Claude Code used in the last 30 days


def skill_md(name, with_name=True):
    header = f"name: {name}\n" if with_name else ""
    description = (
        f"Use when the person asks about {name.replace('-', ' ')}. Explains the steps, "
        "checks the result and names what to do next."
    )
    return f"---\n{header}description: {description}\n---\n\n# {name}\n\nBody.\n"


PACK_SKILLS = 20  # library skills a lock file attributes to two packs
HISTORY_SKILLS = 10  # skills parked and unparked once each before the reads
EXTRA_SERVERS = 6


def make_home(home):
    library = home / ".agents/skills"
    claude = home / ".claude/skills"
    codex = home / ".codex/skills"
    for directory in (library, claude, codex):
        directory.mkdir(parents=True, exist_ok=True)
    library_names = [f"library-skill-{i:03d}" for i in range(LIBRARY_SKILLS)]
    for i, name in enumerate(library_names):
        (library / name).mkdir()
        (library / name / "SKILL.md").write_text(skill_md(name, with_name=i >= NO_NAME_SKILLS))
        (claude / name).symlink_to(library / name)
        if i < DUPLICATES:
            (codex / name).mkdir()
            (codex / name / "SKILL.md").write_text((library / name / "SKILL.md").read_text())
    for i in range(CLAUDE_SKILLS):
        name = f"claude-skill-{i:03d}"
        (claude / name).mkdir()
        (claude / name / "SKILL.md").write_text(skill_md(name))
    for i in range(CODEX_SKILLS):
        name = f"codex-skill-{i:03d}"
        (codex / name).mkdir()
        (codex / name / "SKILL.md").write_text(skill_md(name))
    for i in range(BROKEN_LINKS):
        (claude / f"gone-skill-{i}").symlink_to(library / f"vanished-{i}")
    projects = []
    for i in range(PROJECTS):
        project = home / "code" / f"project-{i:02d}"
        (project / ".git").mkdir(parents=True)
        if i < PROJECT_SKILLS:
            name = f"project-skill-{i:02d}"
            (project / ".agents/skills" / name).mkdir(parents=True)
            (project / ".agents/skills" / name / "SKILL.md").write_text(skill_md(name))
        projects.append(project)
    transcripts = home / ".claude/projects/-work"
    transcripts.mkdir(parents=True)
    now = datetime.datetime.now(datetime.timezone.utc)
    lines = []
    for i, name in enumerate(library_names[:USED_SKILLS]):
        at = (now - datetime.timedelta(days=1 + i % 25)).isoformat()
        lines.append(json.dumps({
            "type": "assistant", "sessionId": f"s{i}", "timestamp": at, "cwd": "/work",
            "message": {"content": [{"type": "tool_use", "name": "Skill", "input": {"skill": name}}]},
        }, separators=(",", ":")))  # compact, as Claude Code writes it
    (transcripts / "session.jsonl").write_text("\n".join(lines) + "\n")
    lock = {"version": 3, "skills": {}}
    for i, name in enumerate(library_names[:PACK_SKILLS]):
        source = f"owner/pack-{'a' if i % 2 else 'b'}"
        lock["skills"][name] = {
            "source": source, "sourceType": "github", "sourceUrl": f"https://github.com/{source}",
            "skillFolderHash": f"{i:040x}", "installedAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z",
        }
    (home / ".agents/.skill-lock.json").write_text(json.dumps(lock))
    # Extras: hook events, MCP servers and instruction files, at home and in
    # each project.
    events = ["PreToolUse", "PostToolUse", "Stop", "SessionStart"]
    hooks = {"hooks": {e: [{"hooks": [{"type": "command", "command": f"echo {e}"}]}] for e in events}}
    (home / ".claude/settings.json").write_text(json.dumps(hooks))
    servers = {f"server-{i}": {"command": "true"} for i in range(EXTRA_SERVERS)}
    (home / ".claude.json").write_text(json.dumps({"mcpServers": servers}))
    (home / ".claude/CLAUDE.md").write_text("Home instructions.\n")
    for project in projects[:PROJECT_SKILLS]:
        (project / "AGENTS.md").write_text("Project instructions.\n")
        (project / ".mcp.json").write_text(json.dumps({"mcpServers": {"project-db": {"command": "true"}}}))
    return projects


def seed_history(cli, home, env):
    """Parks and unparks the last library skills once each with the CLI."""
    names = [f"library-skill-{i:03d}" for i in range(LIBRARY_SKILLS - HISTORY_SKILLS, LIBRARY_SKILLS)]
    for command in ("park", "unpark"):
        subprocess.run([str(cli), command, *names, "--home", str(home), "--json"], env=env,
                       check=True, stdout=subprocess.DEVNULL)


def follow(server, home, calls):
    """Runs each `(tool, arguments)` to its last page. Returns calls made,
    `structuredContent` bytes, response line bytes, seconds and the last
    answer of each tool."""
    before = perf_flows.journal_rows(home)
    log = home / "npx-calls"
    log.write_text("")
    made = structured = whole = 0
    seconds = 0.0
    answers = {}
    for tool, arguments in calls:
        cursor = None
        while True:
            args = dict(arguments, **({"cursor": cursor} if cursor else {}))
            start = time.perf_counter()
            result, line = server.request("tools/call", {"name": tool, "arguments": args})
            seconds += time.perf_counter() - start
            made += 1
            content = result.get("structuredContent")
            if result.get("isError"):
                sys.exit(f"{tool} failed: {json.dumps(content)[:600]}")
            compact = json.dumps(content, separators=(",", ":"), ensure_ascii=False)
            structured += len(compact.encode())
            whole += len(line)
            answers[tool] = content
            page = content.get("page") or {}
            cursor = page.get("next") or page.get("next_cursor")
            if not cursor:
                break
    return {"npx": len(log.read_text().splitlines()), "events": perf_flows.journal_rows(home) - before,
            "calls": made, "structured_bytes": structured, "line_bytes": whole,
            "seconds": seconds}, answers


FLOWS = {
    "skill details": {
        "schema 2": [("skill", {"name": "library-skill-000"})],
        "schema 1": [("library", {"skills": ["library-skill-000"]}),
                     ("skill_links", {"skill": "library-skill-000"}),
                     ("list_events", {"skill": "library-skill-000", "limit": 3})],
    },
    "tidy up": {
        "schema 2": [("overview", {})],
        "schema 1": [("library", {"all": True}), ("diagnose", {})],
    },
    "unused skills": {
        "schema 2": [("skills", {"unused": 30})],
        "schema 1": [("library", {"all": True})],
    },
    "skill lists": {
        "schema 2": [("skill_lists", {})],
        "schema 1": [("listing", {})],
    },
    "extras": {
        "schema 2": [("extras", {})],
        "schema 1": [("extras", {})],
    },
    "usage": {
        "schema 2": [("usage", {})],
        "schema 1": [("skill_usage", {})],
    },
    "history": {
        "schema 2": [("history", {})],
        "schema 1": [("list_events", {})],
    },
    "packs": {
        "schema 2": [("packs", {})],
        "schema 1": [("pack_list", {})],
    },
    "update check": {
        "schema 2": [("check_updates", {})],
        "schema 1": [("outdated", {}), ("pack_list", {"remote": True})],
    },
}


def run_once(cli, base_cli):
    with tempfile.TemporaryDirectory(prefix="perf-agent-reads-") as temp:
        home = Path(temp).resolve()
        projects = make_home(home)
        bin_dir = home / "bin"
        bin_dir.mkdir()
        npx = bin_dir / "npx"
        npx.write_text('#!/bin/sh\necho npx >> "$HOME/npx-calls"\nexit 1\n')
        npx.chmod(0o755)
        env = {
            "HOME": str(home), "SKILL_STUDIO_HOME": str(home),
            "SKILL_STUDIO_PROJECT": os.pathsep.join(str(p) for p in projects),
            "SKILL_STUDIO_TELEMETRY": "0", "PATH": f"{bin_dir}:/usr/bin:/bin",
        }
        seed_history(cli, home, env)
        results = {}
        examples = {}
        for label, build in (("schema 2", cli), ("schema 1", base_cli or cli)):
            # The schema 1 pack, history and usage tools require the developer switch.
            server = perf_flows.Mcp(build, {**env, "SKILL_STUDIO_MCP_DEV_TOOLS": "1"} if label == "schema 1" else env)
            try:
                for flow, ways in FLOWS.items():
                    numbers, answers = follow(server, home, ways[label])
                    if numbers["npx"] or numbers["events"]:
                        sys.exit(f"read changed files or ran npx: {numbers}")
                    if label == "schema 2":
                        if "overview" in answers:
                            overview = answers["overview"]
                            if (overview["counts"]["used"] != USED_SKILLS
                                    or overview["duplicate"]["total"] != DUPLICATES
                                    or overview["broken"]["total"] != BROKEN_LINKS):
                                sys.exit(f"unexpected overview for benchmark home: {overview}")
                        if "skills" in answers and answers["skills"]["count"] != LIBRARY_SKILLS - USED_SKILLS + CLAUDE_SKILLS:
                            sys.exit("unused count does not match the benchmark home")
                        if "skill" in answers and answers["skill"]["name"] != "library-skill-000":
                            sys.exit("detail result did not identify the installed skill")
                        if "history" in answers and answers["history"]["changes"][0]["kind"] != "unpark":
                            sys.exit("history did not start with the newest change")
                        if "packs" in answers and answers["packs"]["count"] != 2:
                            sys.exit("packs did not find the two locked packs")
                    results[f"{flow} ({label})"] = numbers
                    examples.update(answers)
            finally:
                server.close()
        return results, examples, home


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cli", type=Path, required=True, help="built skill-studio CLI with the change")
    parser.add_argument("--base-cli", type=Path, help="built CLI of the base, for the schema 1 flows")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--example", type=Path, help="write the last run's overview answer here")
    args = parser.parse_args()
    runs = []
    for _ in range(args.runs):
        results, examples, _ = run_once(args.cli, args.base_cli)
        runs.append(results)
    print("| Flow | Calls | structuredContent bytes | Response bytes | npx calls | Journal events | Wall time, median |")
    print("| --- | ---: | ---: | ---: | ---: | ---: | ---: |")
    for key in runs[0]:
        median = lambda metric: statistics.median(run[key][metric] for run in runs)
        print(f"| {key} | {median('calls'):.0f} | {median('structured_bytes'):,.0f} | "
              f"{median('line_bytes'):,.0f} | {median('npx'):.0f} | {median('events'):.0f} | "
              f"{median('seconds') * 1000:,.0f} ms |")
    if args.example:
        args.example.write_text(json.dumps(examples.get("overview"), indent=2) + "\n")


if __name__ == "__main__":
    main()
