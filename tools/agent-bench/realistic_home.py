#!/usr/bin/env python3
"""A home folder shaped like a real one: about 90 projects and 180 skills.

The owner's home (2026-12-01) has 89 projects and 189 skills. This builder
makes a home of that shape, seeded, so the Cost check
(`tools/perf-flows.py`) and the agent job suite (`jobs.py`) measure what an
agent pays on a real machine, not on a home with no projects.

- 90 project folders under `~/src`. Skill Studio finds projects in the
  agents' history, so each project gets one Claude Code transcript whose
  records name it as `cwd`, and a `.claude/skills` folder (the marker that
  makes a folder a project). 40 of them hold one skill of their own.
- 110 skills in the shared folder `~/.agents/skills`, most linked into
  `~/.claude/skills` the way `npx skills` links them; 20 hand-made Claude
  Code skills; 10 Codex skills.
- Noise that real homes have: 3 headers that are not valid YAML (an
  unquoted `: `), 3 links in `~/.claude/skills` that point nowhere, 3 skills
  with an identical second copy in `~/.codex/skills` (Codex reads both), 20
  bodies over 500 lines, 5 headers without a description, and 5 long
  descriptions under the 1,024-character limit.
- Uses in the last 30 days for 45 global skills and every project skill, in
  Claude Code transcripts and Codex rollouts, and older uses (35 to 80 days)
  for some unused skills, so "unused" depends on the date.

`build(home, now, seed)` writes the home and returns the truth: which skills
are used, unused, duplicated and broken. Nothing in the home names the
truth.
"""

from __future__ import annotations

import json
import random
import uuid
from datetime import datetime, timedelta, timezone
from pathlib import Path

SEED = 20261201
PROJECTS = 90
PROJECT_SKILLS = 40
UNIVERSAL = 110
CLAUDE_ONLY = 20
CODEX_ONLY = 10
DUPLICATES = 3
BROKEN_YAML = 3
BROKEN_LINKS = 3
LONG_BODIES = 20
NO_DESCRIPTION = 5
LONG_DESCRIPTION = 5
USED_GLOBAL = 45
WINDOW_DAYS = 30

ADJECTIVES = ["amber", "brisk", "cedar", "dusty", "ember", "fable", "glade", "harbor", "indigo", "juniper",
              "kestrel", "lumen", "maple", "north", "onyx", "pine", "quartz", "river", "slate", "tidal"]
NOUNS = ["api", "web", "app", "cli", "infra", "docs", "billing", "search", "mobile", "worker",
         "gateway", "admin", "store", "auth", "data"]
VERBS = ["review", "check", "write", "plan", "audit", "triage", "tune", "draft", "sync", "test",
         "trace", "clean", "ship", "map", "guard"]
OBJECTS = ["sql", "prs", "commits", "releases", "migrations", "logs", "tests", "docs", "copy", "schemas",
           "deps", "queues", "flags", "images", "styles", "costs", "alerts", "routes", "builds", "tokens"]


def _names(rng: random.Random, count: int, parts: list[list[str]], taken: set[str]) -> list[str]:
    out = []
    while len(out) < count:
        name = "-".join(rng.choice(p) for p in parts)
        if name not in taken:
            taken.add(name)
            out.append(name)
    return out


def skill_md(name: str, rng: random.Random, *, body_lines: int = 6, description: str | None = "",
             broken: bool = False) -> str:
    words = name.replace("-", " ")
    if description == "":
        description = f"Use when the task involves {words}. Gives a checklist and the house style for {words}."
    lines = ["---", f"name: {name}"]
    if broken:
        # An unquoted `: ` inside a plain scalar is not valid YAML.
        lines.append(f"description: Use when: the user asks for {words}: then follow the steps")
    elif description is not None:
        lines.append(f"description: {description}")
    lines += ["---", "", f"# {words.title()}", ""]
    lines += [f"{i}. Step {i} of the {words} checklist." for i in range(1, body_lines + 1)]
    return "\n".join(lines) + "\n"


def _iso(t: datetime) -> str:
    return t.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.") + f"{t.microsecond // 1000:03d}Z"


def _jsonl(records: list[dict]) -> str:
    return "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in records)


def _uid(rng: random.Random) -> str:
    return str(uuid.UUID(int=rng.getrandbits(128), version=4))


def claude_transcript(cwd: Path, uses: list[tuple[str, Path, int]], now: datetime, rng: random.Random) -> list[dict]:
    """One Claude Code session in `cwd` that loads each skill with the Skill
    tool, `offset` days ago, in the record shape of docs/agent-skill-conventions.md."""
    sid = _uid(rng)
    records, parent = [], None
    offset = min((o for _, _, o in uses), default=1)
    minute = 0

    def rec(kind: str, message: dict, **extra) -> None:
        nonlocal parent, minute
        minute += 1
        u = _uid(rng)
        records.append({"parentUuid": parent, "isSidechain": False, "userType": "external", "cwd": str(cwd),
                        "sessionId": sid, "version": "2.1.330", "gitBranch": "main", "type": kind,
                        "message": message, "uuid": u,
                        "timestamp": _iso(now - timedelta(days=offset, hours=3) + timedelta(minutes=minute)), **extra})
        parent = u

    rec("user", {"role": "user", "content": "Look at the failing build and fix it."})
    for skill, folder, use_offset in uses:
        offset = use_offset
        tid = "toolu_" + _uid(rng).replace("-", "")[:24]
        rec("assistant", {"role": "assistant", "model": "claude-sonnet-5-5",
                          "content": [{"type": "tool_use", "id": tid, "name": "Skill", "input": {"skill": skill}}]})
        rec("user", {"role": "user", "content": [{"type": "tool_result", "tool_use_id": tid,
                                                    "content": f"Launching skill: {skill}"}]})
        rec("user", {"role": "user", "content": f"Base directory for this skill: {folder}\n\n# {skill}\n1. Step 1."},
            isMeta=True)
        rec("assistant", {"role": "assistant", "model": "claude-sonnet-5-5",
                          "content": [{"type": "text", "text": f"Applied {skill}."}]})
    return records


def codex_rollout(cwd: Path, skill: str, path: Path, when: datetime, rng: random.Random) -> list[dict]:
    """One Codex session where the user invoked `skill` (its `<skill>` block)."""
    sid = _uid(rng)
    ts = _iso(when)
    return [
        {"timestamp": ts, "type": "session_meta", "payload": {"id": sid, "timestamp": ts, "cwd": str(cwd),
                                                              "originator": "codex_cli_rs", "cli_version": "0.172.0",
                                                              "source": "cli", "model_provider": "openai"}},
        {"timestamp": ts, "type": "response_item", "payload": {"type": "message", "role": "user", "content": [
            {"type": "input_text", "text": f"<skill>\n<name>{skill}</name>\n<path>{path}</path>\n# {skill}\n</skill>"}]}},
        {"timestamp": ts, "type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [
            {"type": "output_text", "text": f"Applied {skill}."}]}},
    ]


def build(home: Path, now: datetime, seed: int = SEED) -> dict:
    """Writes the home and returns the truth (names only; no paths)."""
    rng = random.Random(seed)
    taken: set[str] = set()
    projects = _names(rng, PROJECTS, [ADJECTIVES, NOUNS], taken)
    universal = _names(rng, UNIVERSAL, [VERBS, OBJECTS], taken)
    claude_only = _names(rng, CLAUDE_ONLY, [["my"], VERBS, OBJECTS], taken)
    codex_only = _names(rng, CODEX_ONLY, [["cx"], VERBS, OBJECTS], taken)
    gone = _names(rng, BROKEN_LINKS, [["old"], VERBS, OBJECTS], taken)

    # Roles, drawn in a fixed order so each run of one seed gives the same home.
    pool = list(universal)
    rng.shuffle(pool)
    broken = sorted(pool[:BROKEN_YAML])
    duplicates = sorted(pool[BROKEN_YAML:BROKEN_YAML + DUPLICATES])
    rest = pool[BROKEN_YAML + DUPLICATES:]
    long_bodies = set(rest[:LONG_BODIES])
    no_description = set(rest[LONG_BODIES:LONG_BODIES + NO_DESCRIPTION])
    long_description = set(rest[LONG_BODIES + NO_DESCRIPTION:LONG_BODIES + NO_DESCRIPTION + LONG_DESCRIPTION])
    healthy_global = [n for n in universal + claude_only + codex_only if n not in broken]
    candidates = [n for n in healthy_global if n not in duplicates]
    rng.shuffle(candidates)
    used_global = set(duplicates) | set(candidates[:USED_GLOBAL - DUPLICATES])
    unused = sorted(n for n in healthy_global if n not in used_global)
    unlinked = set(rng.sample(sorted(set(universal) - set(duplicates) - set(broken)), 20))

    def write_skill(folder: Path, name: str) -> None:
        folder.mkdir(parents=True)
        description = None if name in no_description else (
            ("Use when the task involves " + name.replace("-", " ") + ". ") * 12 if name in long_description else "")
        (folder / "SKILL.md").write_text(skill_md(name, rng, body_lines=520 if name in long_bodies else 6,
                                                  description=description, broken=name in broken))

    agents, claude, codex = home / ".agents/skills", home / ".claude/skills", home / ".codex/skills"
    for name in universal:
        write_skill(agents / name, name)
        if name not in unlinked:
            claude.mkdir(parents=True, exist_ok=True)
            (claude / name).symlink_to(Path("..", "..", ".agents", "skills", name))
    for name in claude_only:
        write_skill(claude / name, name)
    for name in codex_only:
        write_skill(codex / name, name)
    for name in duplicates:
        (codex / name).mkdir(parents=True)
        (codex / name / "SKILL.md").write_bytes((agents / name / "SKILL.md").read_bytes())
    for name in gone:
        (claude / name).symlink_to(Path("..", "..", ".agents", "skills", name))

    project_dirs = [home / "src" / p for p in projects]
    project_skills = {}
    for i, folder in enumerate(project_dirs):
        (folder / ".claude/skills").mkdir(parents=True)
        (folder / "README.md").write_text(f"# {projects[i]}\n")
        if i < PROJECT_SKILLS:
            name = f"{projects[i]}-conventions"
            project_skills[name] = projects[i]
            write_skill(folder / ".claude/skills" / name, name)

    # Uses: every project skill in its own project, the used global skills
    # spread over the projects, and older uses outside the window.
    global_folder = {n: (agents if n in universal else claude if n in claude_only else codex) / n
                     for n in universal + claude_only + codex_only}
    by_project: dict[int, list[tuple[str, Path, int]]] = {i: [] for i in range(PROJECTS)}
    for i in range(PROJECT_SKILLS):
        name = f"{projects[i]}-conventions"
        by_project[i].append((name, project_dirs[i] / ".claude/skills" / name, 1 + i % 20))
    codex_uses = []
    for n in sorted(used_global):
        if n in codex_only:
            codex_uses.append((n, 2 + len(codex_uses)))
            continue
        for k in range(1 + rng.randrange(3)):
            by_project[rng.randrange(PROJECTS)].append((n, global_folder[n] / "SKILL.md", 1 + rng.randrange(25)))
    old_uses = sorted(set(rng.sample(unused, 15)) - set(codex_only))
    for n in old_uses:
        by_project[rng.randrange(PROJECTS)].append((n, global_folder[n] / "SKILL.md", 35 + rng.randrange(45)))
    transcripts = home / ".claude/projects"
    for i, folder in enumerate(project_dirs):
        uses = sorted(by_project[i], key=lambda u: -u[2]) or [("", folder, 2)]
        # A session per window, so an old use and a recent one keep their own dates.
        for recent in (False, True):
            part = [u for u in uses if u[0] and (u[2] < WINDOW_DAYS) == recent]
            if not part and not (recent and not any(u[0] for u in uses)):
                continue
            records = claude_transcript(folder, part, now, rng)
            out = transcripts / ("-" + str(folder).strip("/").replace("/", "-").replace(".", "-"))
            out.mkdir(parents=True, exist_ok=True)
            (out / f"{records[0]['sessionId']}.jsonl").write_text(_jsonl(records))
    for n, offset in codex_uses:
        when = now - timedelta(days=offset, hours=5)
        records = codex_rollout(project_dirs[offset % PROJECTS], n, global_folder[n] / "SKILL.md", when, rng)
        out = home / ".codex/sessions" / when.strftime("%Y/%m/%d")
        out.mkdir(parents=True, exist_ok=True)
        (out / f"rollout-{when.strftime('%Y-%m-%dT%H-%M-%S')}-{records[0]['payload']['id']}.jsonl").write_text(
            _jsonl(records))

    return {
        "seed": seed,
        "projects": projects,
        "project_skills": sorted(project_skills),
        "universal": sorted(universal),
        "claude_only": sorted(claude_only),
        "codex_only": sorted(codex_only),
        "used_global": sorted(used_global),
        "unused": unused,
        "claude_links": sorted(set(universal) - unlinked),
        "duplicates": duplicates,
        "broken": broken,
        "broken_links": sorted(gone),
        "long_bodies": sorted(long_bodies),
        "no_description": sorted(no_description),
        "long_description": sorted(long_description),
        "skills": len(universal) + len(claude_only) + len(codex_only) + len(project_skills),
    }


if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=Path, required=True, help="the home folder to create (must not exist)")
    parser.add_argument("--seed", type=int, default=SEED)
    args = parser.parse_args()
    truth = build(args.out, datetime.now(timezone.utc), args.seed)
    print(json.dumps({k: (len(v) if isinstance(v, list) else v) for k, v in truth.items()}, indent=1))
