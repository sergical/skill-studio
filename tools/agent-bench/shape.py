#!/usr/bin/env python3
"""Print the shape of a home folder's skill setup as counts only.

Compares a real home with a fixture home without copying names, paths or
text: every value printed is a number. Sessions count by file date, and a
scaled fixture dates every log at build time, so its counts cover all of its
history, not 30 days.

    python3 tools/agent-bench/shape.py --home ~ --home /tmp/fixture/home
"""

from __future__ import annotations

import argparse
import json
import time
from pathlib import Path

AGENT_FOLDERS = {
    "claude-code": (".claude/skills",),
    "codex": (".codex/skills",),
    "opencode": (".config/opencode/skills",),
    "pi": (".pi/agent/skills",),
    "grok-build": (".cursor/skills", ".grok/skills"),
}
SESSION_FOLDERS = {
    "claude-code": (".claude/projects", "*.jsonl"),
    "codex": (".codex/sessions", "*.jsonl"),
    "pi": (".pi/agent/sessions", "*.jsonl"),
}
DAY = 86400


def skill_folders(folder: Path) -> list[Path]:
    if not folder.is_dir():
        return []
    return [p for p in folder.iterdir() if (p / "SKILL.md").is_file()]


def shape(home: Path) -> dict:
    library = skill_folders(home / ".agents/skills")
    lock_path = home / ".agents/.skill-lock.json"
    lock = json.loads(lock_path.read_text()).get("skills", {}) if lock_path.is_file() else {}
    names = {p.name for p in library}
    repo_backed = {name for name in names if name in lock and lock[name].get("sourceType") != "local"}
    from_repo = len(repo_backed)
    agents = {}
    for agent, folders in AGENT_FOLDERS.items():
        entries = [skill for rel in folders for skill in skill_folders(home / rel)]
        links = sum(1 for p in entries if p.is_symlink())
        agents[agent] = {"skills": len(entries), "links": links, "real_folders": len(entries) - links}
    cutoff = time.time() - 30 * DAY
    sessions = {}
    for agent, (rel, pattern) in SESSION_FOLDERS.items():
        files = [p for p in (home / rel).rglob(pattern)] if (home / rel).is_dir() else []
        recent = [p for p in files if p.stat().st_mtime >= cutoff]
        sessions[agent] = {"files_modified_30_days": len(recent), "mb_modified_30_days": round(sum(p.stat().st_size for p in recent) / 1e6, 1)}
    return {
        "library_skills": len(library),
        "from_a_repo": from_repo,
        "no_repo_record": len(library) - from_repo,
        "repos": len({lock[name].get("source") for name in repo_backed}),
        "agents": agents,
        "sessions": sessions,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--home", type=Path, action="append", required=True)
    args = parser.parse_args()
    print(json.dumps({f"home {i + 1}": shape(home.expanduser()) for i, home in enumerate(args.home)}, indent=1))


if __name__ == "__main__":
    main()
