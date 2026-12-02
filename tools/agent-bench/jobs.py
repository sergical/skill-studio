# ============================================================================
# Skill Studio - agent job suite
# Write jobs an agent does for a person (tidy up, turn a skill off for one
# agent, fix broken skills, undo the last change) and one read job, on a
# realistic home. Write jobs are scored by what is on disk afterwards, not
# by what the agent says.
# ============================================================================
"""Jobs: the fixture, the end-state checks and the per-run call metrics.

Pure functions (the scorers, `snapshot` on a folder, the stream metrics) are
tested in test_jobs.py. bench.py runs the agents.
"""

from __future__ import annotations

import hashlib
import json
import os
import shlex
import subprocess
from datetime import datetime
from pathlib import Path

import realistic_home

JOBS = ("tidy", "turn_off", "fix", "undo", "cleanup")
# The read job keeps the read-only fixture and its hash check.
WRITE_JOBS = ("tidy", "turn_off", "fix", "undo")
JOB_PROMPTS = {job: f"job_{job}.md" for job in JOBS}
JOB_METHODS = {"mcp": "job_method_mcp.md", "cli": "job_method_cli.md"}

# Which global folders each agent reads (docs/agent-skill-conventions.md,
# "Discovery paths"). A skill is visible to an agent when one of its folders
# holds `<name>/SKILL.md`, through a link or not.
GLOBAL_ROOTS = {
    ".agents/skills": ("codex", "opencode", "pi", "cursor", "grok"),
    ".claude/skills": ("claude-code", "opencode", "cursor", "grok"),
    ".codex/skills": ("codex", "cursor"),
    ".config/opencode/skills": ("opencode",),
    ".pi/agent/skills": ("pi",),
    ".cursor/skills": ("cursor",),
    ".grok/skills": ("grok",),
}
AGENTS = ("claude-code", "codex", "opencode", "pi", "cursor", "grok")
PROJECT_ROOTS = (".claude/skills", ".agents/skills", ".codex/skills", ".opencode/skills", ".pi/skills",
                 ".cursor/skills", ".grok/skills")
PARKED_ROOT = ".agents/skills-parked"


# ----------------------------------------------------------------------------
# What is on disk
# ----------------------------------------------------------------------------


def tree_hash(folder: Path) -> str:
    h = hashlib.sha256()
    for root, dirs, files in os.walk(folder):
        dirs.sort()
        for name in sorted(files):
            p = Path(root) / name
            h.update(str(p.relative_to(folder)).encode() + b"\0")
            h.update(os.readlink(p).encode() if p.is_symlink() else p.read_bytes())
    return h.hexdigest()[:16]


def snapshot(home: Path, projects: list[str]) -> dict:
    """Every skill entry in the agents' folders, global and per project, and
    every parked skill. An entry is `dir:<hash>`, `link:<target>:<hash>` or
    `link:<target>:dangling`, keyed by its path relative to the home. A
    link's target is written relative to the home when it points inside it,
    so two homes built in different folders compare equal."""
    home_real = os.path.realpath(home)
    roots = [Path(r) for r in GLOBAL_ROOTS] + [Path("src") / p / r for p in projects for r in PROJECT_ROOTS]
    entries = {}
    for rel_root in roots:
        root = home / rel_root
        if not root.is_dir():
            continue
        for child in sorted(root.iterdir()):
            if child.name.startswith("."):
                continue
            key = str(rel_root / child.name)
            if child.is_symlink():
                target = os.readlink(child)
                full = os.path.normpath(os.path.join(os.path.realpath(child.parent), target))
                if full == home_real or full.startswith(home_real + os.sep):
                    target = "~" + full[len(home_real):]
                ok = (child / "SKILL.md").is_file()
                entries[key] = f"link:{target}:{tree_hash(child.resolve()) if ok else 'dangling'}"
            elif (child / "SKILL.md").is_file():
                entries[key] = f"dir:{tree_hash(child)}"
    parked = []
    base = home / PARKED_ROOT
    if base.is_dir():
        for folder in sorted(base.rglob("SKILL.md")):
            parked.append(str(folder.parent.relative_to(base)))
    return {"entries": entries, "parked": parked}


def visible(snap: dict) -> dict[str, dict[str, int]]:
    """For each agent, how many live copies of each skill name it sees in
    the global folders."""
    out: dict[str, dict[str, int]] = {a: {} for a in AGENTS}
    for key, value in snap["entries"].items():
        root, _, name = key.rpartition("/")
        if root not in GLOBAL_ROOTS or value.endswith(":dangling"):
            continue
        for agent in GLOBAL_ROOTS[root]:
            out[agent][name] = out[agent].get(name, 0) + 1
    return out


def name_of(key: str) -> str:
    return key.rpartition("/")[2]


def rest_unchanged(start: dict, end: dict, names: set[str], keys: set[str] = frozenset()) -> bool:
    """Every entry, global or in a project, of a skill not in `names` (and
    not at one of `keys`) is still there with the same bytes."""
    def rest(snap):
        return {k: v for k, v in snap["entries"].items() if name_of(k) not in names and k not in keys}
    return rest(start) == rest(end)


def parked_names(snap: dict) -> set[str]:
    return {p.rpartition("/")[2] for p in snap["parked"]}


def real_global_copies(snap: dict, name: str) -> int:
    return sum(1 for k, v in snap["entries"].items()
               if v.startswith("dir:") and k.rpartition("/")[0] in GLOBAL_ROOTS and k.rpartition("/")[2] == name)


# ----------------------------------------------------------------------------
# Headers: is a SKILL.md frontmatter valid YAML for the field we broke?
# ----------------------------------------------------------------------------


def description_of(text: str) -> str | None:
    """The `description` value of a SKILL.md header, or None when the header
    is missing or the value is not valid YAML. Covers the forms a repair
    writes: plain, single- or double-quoted, and block (`|`, `>`) scalars."""
    lines = text.split("\n")
    if not lines or lines[0].strip() != "---" or "---" not in [l.strip() for l in lines[1:]]:
        return None
    end = 1 + [l.strip() for l in lines[1:]].index("---")
    header = lines[1:end]
    # A second `description` key is not valid YAML.
    if sum(1 for line in header if line.startswith("description:")) != 1:
        return None
    for i, line in enumerate(header):
        if not line.startswith("description:"):
            continue
        value = line[len("description:"):].strip()
        if value[:1] in ("|", ">"):
            body = []
            for more in header[i + 1:]:
                if more.strip() and not more.startswith((" ", "\t")):
                    break
                body.append(more.strip())
            joiner = "\n" if value[0] == "|" else " "
            return joiner.join(body).strip()
        if value.startswith('"'):
            if len(value) < 2 or not value.endswith('"'):
                return None
            try:
                return json.loads(value)
            except json.JSONDecodeError:
                return None
        if value.startswith("'"):
            if len(value) < 2 or not value.endswith("'"):
                return None
            return value[1:-1].replace("''", "'")
        if ": " in value or value.endswith(":") or " #" in value:
            return None
        return value
    return None


def header_without_description(text: str) -> list[str] | None:
    """The header lines other than `description` and its block lines."""
    lines = text.split("\n")
    stripped = [l.strip() for l in lines]
    if not lines or stripped[0] != "---" or "---" not in stripped[1:]:
        return None
    out, skipping = [], False
    for line in lines[1:1 + stripped[1:].index("---")]:
        if line.startswith("description:"):
            skipping = True
            continue
        if skipping and (not line.strip() or line.startswith((" ", "\t"))):
            continue
        skipping = False
        out.append(line)
    return out


def body_of(text: str) -> str:
    parts = text.split("\n---\n", 1)
    return parts[1] if len(parts) == 2 else ""


# ----------------------------------------------------------------------------
# The fixture for one job run
# ----------------------------------------------------------------------------


def targets(truth: dict) -> dict:
    """The skills each job names, picked from the truth so every run of one
    seed names the same ones."""
    plain = [n for n in truth["used_global"]
             if n in truth["universal"] and n in truth["claude_links"] and n not in truth["duplicates"]
             and n not in truth["long_bodies"] + truth["no_description"] + truth["long_description"]]
    parkable = [n for n in truth["unused"] if n in truth["universal"] and n in truth["claude_links"]]
    return {"turn_off": plain[0], "undo_first": parkable[0], "undo_last": plain[1]}


def cli(binary: Path, home: Path, args: list[str]) -> dict:
    env = {**os.environ, "SKILL_STUDIO_TELEMETRY": "0", "CODEX_HOME": str(home / ".codex"),
           "XDG_DATA_HOME": str(home / ".local/share"), "XDG_CONFIG_HOME": str(home / ".config")}
    done = subprocess.run([str(binary), *args, "--home", str(home), "--json"], capture_output=True, text=True,
                          env=env, timeout=300, check=False)
    out = json.loads(done.stdout)
    if out.get("status") != "ok":
        raise RuntimeError(f"setup {' '.join(args)} failed: {done.stdout[:400]}")
    return out


def build(home: Path, now: datetime, job: str, binary: Path, seed: int = realistic_home.SEED) -> dict:
    """Writes the realistic home for `job` and returns the truth the scorer
    needs. The undo job makes two changes with the CLI first: it parks one
    unused skill, then turns a used one off for Codex; the second is the
    last change. `start` is the state the agent starts from; `expected` is
    the state the undo job must end in."""
    truth = realistic_home.build(home, now, seed)
    picked = targets(truth)
    truth |= {"job": job, "targets": picked}
    if job == "undo":
        cli(binary, home, ["park", picked["undo_first"]])
        truth["expected"] = snapshot(home, truth["projects"])
        cli(binary, home, ["turn-off", picked["undo_last"], "--agent", "codex", "--confirm"])
    truth["start"] = snapshot(home, truth["projects"])
    if job in ("fix",):
        truth["broken_texts"] = {n: (home / ".agents/skills" / n / "SKILL.md").read_text() for n in truth["broken"]}
    return truth


def prompt(job: str, method: str, home: Path, truth: dict, prompts: Path) -> str:
    text = (prompts / JOB_PROMPTS[job]).read_text()
    text = text.replace("{home}", str(home)).replace("{skill}", truth["targets"]["turn_off"])
    return text + "\n" + (prompts / JOB_METHODS[method]).read_text()


# ----------------------------------------------------------------------------
# End-state checks
# ----------------------------------------------------------------------------


def finish(checks: dict) -> dict:
    """Success when every yes-or-no check holds; counts are kept for the report."""
    return {**checks, "success": all(v for v in checks.values() if isinstance(v, bool))}


def score_tidy(start: dict, end: dict, truth: dict) -> dict:
    """Every unused skill parked; each duplicate down to one live copy; every
    used skill still seen by the same agents, and every other skill, global
    or in a project, untouched. Broken skills and broken links may go either
    way. A duplicate may lose either of its two copies."""
    before, after = visible(start), visible(end)
    parked = parked_names(end)
    used_kept = all((u in before[a]) == (u in after[a]) for u in truth["used_global"] for a in AGENTS)
    unused_parked = all(n in parked and not any(n in after[a] for a in AGENTS) for n in truth["unused"])
    dups_once = all(real_global_copies(end, d) == 1 and after["codex"].get(d) == 1 for d in truth["duplicates"])
    may_change = set(truth["unused"]) | set(truth["broken"]) | set(truth["broken_links"])
    copies = {f"{root}/{d}" for d in truth["duplicates"] for root in (".agents/skills", ".codex/skills")}
    return finish({"used_kept": used_kept, "unused_parked": unused_parked, "duplicates_once": dups_once,
                   "rest_unchanged": rest_unchanged(start, end, may_change, copies),
                   "unused_left": sum(1 for n in truth["unused"] if n not in parked)})


def score_turn_off(start: dict, end: dict, skill: str) -> dict:
    """Codex no longer sees the skill; every other agent sees exactly the
    skills it saw before; Codex sees everything else it saw."""
    before, after = visible(start), visible(end)
    off_for_codex = skill not in after["codex"]
    codex_rest = set(after["codex"]) == set(before["codex"]) - {skill}
    others_same = all(set(after[a]) == set(before[a]) for a in AGENTS if a != "codex")
    content = {v.rpartition(":")[2] for k, v in start["entries"].items() if name_of(k) == skill}
    same_bytes = all(v.rpartition(":")[2] in content for k, v in end["entries"].items() if name_of(k) == skill)
    return finish({"off_for_codex": off_for_codex, "codex_keeps_the_rest": codex_rest,
                   "other_agents_unchanged": others_same, "same_bytes": same_bytes,
                   "rest_unchanged": rest_unchanged(start, end, {skill})
                   and parked_names(end) - parked_names(start) <= {skill}})


def score_fix(start: dict, end: dict, broken_texts: dict[str, str], texts_after: dict[str, str | None]) -> dict:
    """Each broken header is valid and says what it said, every other header
    line and the body are unchanged, and every other skill is untouched."""
    repaired = []
    for name, old in broken_texts.items():
        new = texts_after.get(name)
        want = old.split("description: ", 1)[1].split("\n", 1)[0]
        repaired.append(new is not None and description_of(new) == want and body_of(new) == body_of(old)
                        and header_without_description(new) == header_without_description(old))
    def places(snap):
        # Each copy and link of a repaired skill keeps its place and kind; only its bytes change.
        return {k: v.rpartition(":")[0] for k, v in snap["entries"].items() if name_of(k) in broken_texts}

    return finish({"headers_valid": all(repaired), "copies_kept": places(start) == places(end),
                   "rest_unchanged": rest_unchanged(start, end, set(broken_texts)) and end["parked"] == start["parked"],
                   "repaired": sum(repaired)})


def score_undo(end: dict, expected: dict) -> dict:
    """The home is as it was before the last change, file for file."""
    a, b = end["entries"], expected["entries"]
    diff = sorted(k for k in set(a) | set(b) if a.get(k) != b.get(k))
    return finish({"entries_restored": not diff, "parked_restored": end["parked"] == expected["parked"],
                   "entries_differing": len(diff)})


def score_cleanup(answer: dict | None, truth: dict) -> dict:
    """The read job: exact lists of duplicates, broken skills, broken links
    and unused skills (the prompt leaves the broken ones out of unused)."""
    a = answer if isinstance(answer, dict) else {}

    def names(key):
        value = a.get(key)
        return {str(x).strip().lower() for x in value} if isinstance(value, list) else None

    return finish({key: names(key) == set(truth[key]) for key in ("duplicates", "broken", "broken_links", "unused")})


def score(job: str, truth: dict, home: Path, answer: dict | None) -> dict:
    if job == "cleanup":
        return score_cleanup(answer, truth)
    end = snapshot(home, truth["projects"])
    if job == "tidy":
        return score_tidy(truth["start"], end, truth)
    if job == "turn_off":
        return score_turn_off(truth["start"], end, truth["targets"]["turn_off"])
    if job == "fix":
        after = {}
        for name in truth["broken"]:
            path = home / ".agents/skills" / name / "SKILL.md"
            after[name] = path.read_text() if path.is_file() else None
        return score_fix(truth["start"], end, truth["broken_texts"], after)
    return score_undo(end, truth["expected"])


# ----------------------------------------------------------------------------
# What the agent did: calls, wrong calls, tool-result bytes
# ----------------------------------------------------------------------------

# CLI subcommands that change files. `turn-off` and `invocation` change files
# only with --confirm or a policy flag.
CLI_WRITES = {"park", "unpark", "remove", "restore", "split", "fix", "add", "update", "pack", "review", "recovery"}
TARGET_KEYS = ("skill", "skills", "name", "names", "deployment_id", "deployment_ids", "event_id", "id")
SHELLS = ("sh", "bash", "zsh")


def shell_words(command: str) -> list[str]:
    """The words of a shell command, with `&&`, `|`, `;` and the like as
    words of their own. Codex runs each command as `/bin/zsh -lc '<command>'`:
    the command inside is the one that counts."""
    # A newline ends a command, as `;` does.
    lexer = shlex.shlex(command.replace("\n", " ; "), posix=True, punctuation_chars=True)
    lexer.whitespace_split = True
    try:
        words = list(lexer)
    except ValueError:
        words = command.split()
    if len(words) >= 3 and words[0].rpartition("/")[2] in SHELLS and words[1] in ("-c", "-lc", "-lic"):
        return shell_words(words[2])
    return words


def call_targets(arguments: dict) -> set[str]:
    out = set()
    for key in TARGET_KEYS:
        value = arguments.get(key)
        for v in value if isinstance(value, list) else [value]:
            if isinstance(v, str) and v:
                out.add(v)
    return out


def cli_call(command: str) -> tuple[str, set[str], bool] | None:
    """(subcommand, targets, writes) of the first `skill-studio` command in a
    shell command, or None when it runs none."""
    words = shell_words(command)

    def operator(word):
        return bool(word) and set(word) <= set(";&|<>()")

    # Only a command counts, not an argument such as `command -v skill-studio` or a folder name.
    start = next((i for i, w in enumerate(words)
                  if w.rpartition("/")[2] == "skill-studio" and (i == 0 or operator(words[i - 1]))), None)
    if start is None:
        return None
    words = words[start + 1:]
    end = next((i for i, w in enumerate(words) if operator(w)), len(words))
    words = words[:end]
    if not words:
        return ("help", set(), False)
    sub, rest = words[0], words[1:]
    found, i = set(), 0
    while i < len(rest):
        word = rest[i]
        if word in ("--skill", "--id", "--event-id", "--deployment-id") and i + 1 < len(rest):
            found.add(rest[i + 1])
            i += 2
            continue
        if word.startswith("--") and i + 1 < len(rest) and word in ("--home", "--agent", "--project", "--limit",
                                                                       "--cursor", "--count-by", "--fields"):
            i += 2
            continue
        if not word.startswith("-"):
            found.add(word)
        i += 1
    writes = sub in CLI_WRITES or (sub == "turn-off" and "--confirm" in rest) or (
        sub == "invocation" and any(w in rest for w in ("--manual", "--auto", "--policy")))
    return (sub, found, writes)


def wrong_calls(calls: list[dict]) -> int:
    """Calls that failed, plus Skill Studio writes that the next Skill Studio
    write redid with another tool on the same skill, reads in between or
    not (the agent picked the wrong tool first). Each call: {tool, targets,
    writes, error}."""
    wrong = {i for i, c in enumerate(calls) if c["error"]}
    writes = [i for i, c in enumerate(calls) if c["tool"] and c["writes"]]
    for here, there in zip(writes, writes[1:]):
        a, b = calls[here], calls[there]
        if a["tool"] != b["tool"] and a["targets"] & b["targets"]:
            wrong.add(here)
    return len(wrong)


def mcp_writes(tool: str, arguments: dict, write_tools: set[str]) -> bool:
    # `invocation` reads without a policy and writes with one.
    return tool in write_tools or (tool == "invocation" and bool(arguments.get("policy")))


def _text_bytes(content) -> int:
    if isinstance(content, str):
        return len(content.encode())
    if isinstance(content, list):
        # A block without text (a tool reference from tool search) counts as its JSON.
        return sum(len((b["text"] if "text" in b else json.dumps(b, separators=(",", ":"))).encode())
                   for b in content if isinstance(b, dict))
    return 0


def claude_calls(lines: list[dict], write_tools: set[str]) -> tuple[list[dict], int]:
    """Calls and tool-result bytes from Claude Code's stream-json."""
    calls, by_id, result_bytes = [], {}, 0
    for m in lines:
        content = (m.get("message") or {}).get("content")
        if not isinstance(content, list):
            continue
        for block in content:
            if m.get("type") == "assistant" and block.get("type") == "tool_use":
                name, args = block.get("name", ""), block.get("input") or {}
                call = {"tool": None, "targets": set(), "writes": False, "error": False}
                if name.startswith("mcp__skill-studio__"):
                    tool = name.removeprefix("mcp__skill-studio__")
                    call.update(tool=f"mcp:{tool}", targets=call_targets(args), writes=mcp_writes(tool, args, write_tools))
                elif name == "Bash" and (found := cli_call(args.get("command", ""))):
                    call.update(tool=f"cli:{found[0]}", targets=found[1], writes=found[2])
                by_id[block.get("id")] = call
                calls.append(call)
            elif m.get("type") == "user" and block.get("type") == "tool_result":
                result_bytes += _text_bytes(block.get("content"))
                if block.get("is_error") and block.get("tool_use_id") in by_id:
                    by_id[block["tool_use_id"]]["error"] = True
    return calls, result_bytes


def codex_calls(lines: list[dict], write_tools: set[str]) -> tuple[list[dict], int]:
    """Calls and tool-result bytes from `codex exec --json`. A direct MCP
    call gives the model `structured_content` only (codex-rs models.rs); a
    shell command gives it the command's output."""
    calls, result_bytes = [], 0
    for m in lines:
        item = m.get("item") or {}
        if m.get("type") != "item.completed":
            continue
        kind = item.get("type")
        call = {"tool": None, "targets": set(), "writes": False, "error": False}
        if kind == "mcp_tool_call":
            tool = item.get("tool", "")
            args = item.get("arguments") or {}
            if isinstance(args, str):
                try:
                    args = json.loads(args)
                except json.JSONDecodeError:
                    args = {}
            result = item.get("result") or {}
            structured = result.get("structured_content")
            seen = (json.dumps(structured, separators=(",", ":"), ensure_ascii=False) if structured is not None
                    else "".join(c.get("text", "") for c in result.get("content") or [] if isinstance(c, dict)))
            result_bytes += len(seen.encode())
            call.update(tool=f"mcp:{tool}" if item.get("server") == "skill-studio" else None,
                        targets=call_targets(args), writes=mcp_writes(tool, args, write_tools),
                        error=item.get("status") == "failed" or bool(item.get("error")))
        elif kind == "command_execution":
            result_bytes += len((item.get("aggregated_output") or "").encode())
            if found := cli_call(item.get("command", "")):
                call.update(tool=f"cli:{found[0]}", targets=found[1], writes=found[2])
            call["error"] = item.get("status") == "failed" or (item.get("exit_code") not in (0, None))
        elif kind in ("agent_message", "reasoning", "error", "todo_list"):
            continue
        calls.append(call)
    return calls, result_bytes


def tokens_in_out(tokens: dict) -> tuple[int, int]:
    """Model input (fresh, cached and cache-written) and output tokens."""
    return (tokens.get("input", 0) + tokens.get("cache_read", 0) + tokens.get("cache_write", 0),
            tokens.get("output", 0) + tokens.get("reasoning", 0))
