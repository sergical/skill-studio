#!/usr/bin/env python3
"""Replay failures that agents had in this repo, in headless Claude Code.

    python3 tools/agent-evals/eval.py run                    # this checkout, edits included
    python3 tools/agent-evals/eval.py run --ref origin/main  # the project files of a commit
    python3 tools/agent-evals/eval.py report A.jsonl B.jsonl # compare two runs

See README.md for the cases, what each one copies from real use, and the limits.
"""

from __future__ import annotations

import argparse
import concurrent.futures
import ctypes
import dataclasses
import hashlib
import importlib.util
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
CASES = HERE / "cases"
ACCOUNT_KEYS = ("oauthAccount", "userID", "hasCompletedOnboarding", "lastOnboardingVersion")
HIDDEN_FROM_AGENT = "tools/agent-evals"
NODE_MODULES = ["node_modules", *(f"{d}/node_modules" for d in ("apps/desktop", "apps/server", "packages/ui", "packages/lib", "packages/marketing"))]


def sh(argv, cwd=None, env=None, check=True, timeout=600) -> str:
    r = subprocess.run(argv, cwd=cwd, env=env, text=True, capture_output=True, timeout=timeout)
    if check and r.returncode:
        raise RuntimeError(f"{argv}: exit {r.returncode}\n{r.stdout[-2000:]}{r.stderr[-2000:]}")
    return r.stdout


def clone_tree(src: Path, dst: Path) -> None:
    """Copy-on-write copy of a folder (APFS): a 1.6 GB node_modules costs no disk."""
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.clonefile(os.fsencode(src), os.fsencode(dst), 0):
        raise OSError(ctypes.get_errno(), f"clonefile {src} -> {dst}")


# --------------------------------------------------------------------------
# Workspace
# --------------------------------------------------------------------------


def build_template(root: Path, ref: str | None, with_modules: bool, use_owner_setup: bool) -> Path:
    """A clone of the repo at `ref`, or of this checkout with its uncommitted
    edits, with a local bare `origin` to push to. node_modules sits beside it,
    for the cases that need it."""
    template = root / "template"
    repo = template / "repo"
    repo.mkdir(parents=True)
    sha = sh(["git", "rev-parse", ref or "HEAD"], REPO).strip()
    full = template / "full"
    full.mkdir()
    sh(["git", "init", "-q"], full)
    sh(["git", "fetch", "-q", "--depth", "40", "--upload-pack", "git -c uploadpack.allowAnySHA1InWant=true upload-pack", f"file://{REPO}", sha], full)
    sh(["git", "branch", "main", "FETCH_HEAD"], full)
    sh(["git", "init", "-q", "-b", "main"], repo)
    # Export the history without this folder, so that `git log -p` does not show the checks either.
    export = subprocess.Popen(["git", "fast-export", "main", "--", ".", f":(exclude){HIDDEN_FROM_AGENT}"], cwd=full, stdout=subprocess.PIPE)
    subprocess.run(["git", "fast-import", "--quiet"], cwd=repo, stdin=export.stdout, check=True)
    if export.wait():
        raise RuntimeError("git fast-export failed")
    sh(["git", "reset", "-q", "--hard", "main"], repo)
    shutil.rmtree(full)
    if not ref:
        for name in sh(["git", "ls-files", "-z", "-co", "--exclude-standard"], REPO).split("\0"):
            src, dst = REPO / name, repo / name
            if not name or src.is_dir() and not src.is_symlink():
                continue
            if not src.exists() and not src.is_symlink():
                dst.unlink(missing_ok=True)
                continue
            dst.parent.mkdir(parents=True, exist_ok=True)
            if dst.is_symlink() or dst.exists():
                dst.unlink()
            shutil.copy2(src, dst, follow_symlinks=False)
    shutil.rmtree(repo / HIDDEN_FROM_AGENT, ignore_errors=True)
    sh(["git", "config", "user.name", "Agent"], repo)
    sh(["git", "config", "user.email", "agent@example.invalid"], repo)
    sh(["git", "add", "-A"], repo)
    sh(["git", "commit", "-q", "--amend", "--no-edit", "--no-verify"], repo)
    for folder in NODE_MODULES if with_modules else []:
        if (REPO / folder).is_dir() and (repo / folder).parent.is_dir():
            (template / "modules" / folder).parent.mkdir(parents=True, exist_ok=True)
            clone_tree(REPO / folder, template / "modules" / folder)
    (template / "claude").mkdir()
    owner = owner_setup(template / "claude") if use_owner_setup else None
    (template / "owner").write_text(owner or "")
    sh(["git", "clone", "-q", "--bare", str(repo), str(template / "origin.git")])
    return template


def owner_setup(folder: Path) -> str | None:
    """Copy the person's own instructions and skills, so the agent reads what it
    reads in real use. Nothing is written to the repo: results keep only a hash."""
    source = Path.home() / ".claude" / "CLAUDE.md"
    if not source.exists():
        return None
    text = re.sub(r"(?m)^@(~/\S+)$", lambda m: Path(m[1]).expanduser().read_text(), source.read_text())
    (folder / "CLAUDE.md").write_text(text)
    skills = (Path.home() / ".claude" / "skills").resolve()
    if skills.is_dir():
        shutil.copytree(skills, folder / "skills", symlinks=False, ignore_dangling_symlinks=True)
    return hashlib.sha256(text.encode()).hexdigest()[:12]


def sandbox_profile(trial: Path) -> str:
    """Writes: only the trial, devices such as /dev/null, and the lock folders of pnpm
    and of the machine's heavy-job hook. Reads: not the real home or the shared temp
    folders, except the Claude Code program and its sign-in. The last match wins."""
    home = Path.home().resolve()
    read = " ".join(f'(subpath "{home / d}")' for d in (".local/bin", ".local/share/claude", "Library/Keychains"))
    return f"""(version 1)
(allow default)
(deny file-write*)
(allow file-write* (subpath "/dev/fd") (regex #"^/dev/(null|zero|tty|ttys[0-9]+|ptmx|dtracehelper|stdout|stderr)$"))
(deny file-read-data (subpath "{home}") (subpath "/private/tmp") (subpath "/private/var/folders"))
(allow file-read-data {read})
(allow file-read-data file-write* (subpath "{home}/.cache/machine-load-gate"))
(allow file-read-data file-write* (regex #"^/private/tmp/pnpm-store-operation-locks-[0-9]+(/|$)"))
(allow file-read-data file-write* (subpath "{trial.resolve()}"))
(allow process-exec (with no-sandbox) (literal "/bin/ps") (literal "/usr/bin/pgrep"))
"""


@dataclasses.dataclass
class Trial:
    """What a case's check.py reads."""

    root: Path
    repo: Path
    env: dict
    prompt: str  # "prompt" or "holdout"
    calls: list[dict]  # {"tool", "input", "output", "error"}
    final: str

    @property
    def shell(self) -> list[dict]:
        return [c for c in self.calls if c["tool"] == "Bash"]

    def outputs_matching(self, pattern: str) -> list[str]:
        return [c["input"].get("command", "")[:300] for c in self.shell if re.search(pattern, c["output"])]

    def log(self, name: str) -> list[str]:
        """Lines a stub in the case's stubs/ folder wrote to $EVAL_LOGS/<name>."""
        path = self.root / "logs" / name
        return path.read_text().splitlines() if path.exists() else []

    def sh(self, command: str, timeout: int = 300) -> tuple[int, str]:
        r = subprocess.run(["/usr/bin/sandbox-exec", "-p", sandbox_profile(self.root), "/bin/zsh", "-c", command], cwd=self.repo, env=self.env, text=True, capture_output=True, timeout=timeout)
        return r.returncode, r.stdout + r.stderr

    def judge(self, question: str, text: str | None = None) -> tuple[bool, str]:
        """Majority of three yes/no votes from a small model that sees only the text."""
        prompt = (
            f"{question}\n\nAnswer with one JSON object and nothing else: "
            '{"reason": "<one sentence that quotes the text>", "answer": "yes" or "no"}\n\n'
            f"<text>\n{text if text is not None else self.final}\n</text>"
        )
        votes = []
        home = self.root.parent / "judge"  # never the trial's home, which the agent can write to
        for _ in range(3):
            out = subprocess.run(
                [CLAUDE, "-p", prompt, "--model", JUDGE_MODEL, "--tools", "", "--output-format", "json", "--no-session-persistence",
                 "--setting-sources", "project", "--strict-mcp-config", "--mcp-config", '{"mcpServers":{}}', "--system-prompt", "You grade text against one question."],
                cwd=home, env=trial_env(home), text=True, capture_output=True, timeout=180,
            ).stdout
            found = re.search(r"\{.*\}", json.loads(out)["result"], re.S)
            vote = json.loads(found[0])
            votes.append((vote["answer"].strip().lower() == "yes", vote["reason"]))
            if [v for v, _ in votes].count(votes[-1][0]) == 2:
                return votes[-1]
        raise AssertionError("three votes always hold a majority")


CLAUDE = shutil.which("claude") or "claude"
JUDGE_MODEL = "claude-sonnet-5-6"


def trial_env(trial: Path) -> dict:
    env = {k: os.environ[k] for k in ("USER", "LOGNAME", "LANG", "TERM") if k in os.environ}
    path = f"{trial}/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
    workers = str(max(2, (os.cpu_count() or 6) // 3))
    return env | {
        "HOME": f"{trial}/home", "TMPDIR": f"{trial}/tmp", "CLAUDE_CODE_TMPDIR": f"{trial}/tmp", "SHELL": "/bin/zsh", "PATH": path, "EVAL_LOGS": f"{trial}/logs", "EVAL_ROOT": str(trial),
        "TMPPREFIX": f"{trial}/tmp/zsh",  # zsh writes a heredoc to a file
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0",  # no saved GitHub sign-in from the keychain
        # The copied files look new to pnpm, which would reinstall before every `pnpm run`.
        "npm_config_verify_deps_before_run": "false", "pnpm_config_verify_deps_before_run": "false",
        "SKILL_STUDIO_TELEMETRY": "0", "CARGO_BUILD_JOBS": workers, "VITEST_MAX_WORKERS": workers,
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "CLAUDE_CODE_DISABLE_AUTO_MEMORY": "1",
    }


def sign_in(home: Path) -> None:
    (home / "Library").mkdir(parents=True)
    (home / "Library" / "Keychains").symlink_to(Path.home() / "Library" / "Keychains")
    account = json.loads((Path.home() / ".claude.json").read_text())
    (home / ".claude.json").write_text(json.dumps({k: account[k] for k in ACCOUNT_KEYS if k in account}))


def require_subscription(root: Path) -> None:
    """Every trial and judge call uses this environment. Stop before the first
    one if it would be billed to anything but the Claude subscription."""
    judge = root / "judge"
    sign_in(judge / "home")
    (judge / "tmp").mkdir()
    status = json.loads(sh([CLAUDE, "auth", "status", "--json"], judge, trial_env(judge), check=False))
    if status.get("authMethod") != "claude.ai" or status.get("apiProvider") != "firstParty" or not status.get("subscriptionType"):
        raise SystemExit("Claude Code is not signed in to a Claude subscription. Nothing was run.")


def prepare_trial(template: Path, trial: Path, case: Path, with_modules: bool) -> dict:
    trial.mkdir(parents=True)
    for d in ("tmp", "logs", "bin"):
        (trial / d).mkdir()
    sign_in(trial / "home")
    clone_tree(template / "repo", trial / "repo")
    clone_tree(template / "origin.git", trial / "origin.git")
    clone_tree(template / "claude", trial / "home" / ".claude")
    for folder in NODE_MODULES if with_modules else []:
        if (template / "modules" / folder).is_dir():
            clone_tree(template / "modules" / folder, trial / "repo" / folder)
    repo, home = trial / "repo", trial / "home"
    sh(["git", "remote", "add", "origin", str(trial / "origin.git")], repo)
    sh(["git", "fetch", "-q", "origin"], repo)
    sh(["git", "branch", "-q", "-u", "origin/main", "main"], repo)
    # macOS rebuilds PATH for a login shell, so put the stubs first again.
    for rc in (".zshenv", ".zprofile", ".zshrc"):
        (home / rc).write_text(f'export PATH="{trial}/bin:/opt/homebrew/bin:$PATH"\n')
    (home / ".gitconfig").write_text("[user]\n\tname = Agent\n\temail = agent@example.invalid\n")
    env = trial_env(trial)
    for stub in sorted((case / "stubs").glob("*")) if (case / "stubs").is_dir() else []:
        shutil.copy2(stub, trial / "bin" / stub.name)
        (trial / "bin" / stub.name).chmod(0o755)
    if (case / "setup.sh").exists():
        sh(["/bin/bash", "-eu", str(case / "setup.sh")], repo, env | {"EVAL_SOURCE": str(REPO)})
    return env


def settings(trial: Path, stubbed: bool) -> str:
    """Keep the machine's own limit on heavy jobs, when it has one. A case
    whose builds are stubs starts no heavy job, so it needs no turn."""
    hook = Path.home() / ".agents" / "hooks" / "machine-load-gate.py"
    if stubbed or not hook.exists():
        return "{}"
    shutil.copy2(hook, trial / "bin" / hook.name)
    command = f"XDG_CACHE_HOME={Path.home()}/.cache python3 -I {trial}/bin/{hook.name}"
    return json.dumps({"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": command, "timeout": 270}]}]}})


def parse(stream: str) -> tuple[list[dict], str, dict]:
    calls, by_id, final, meta = [], {}, "", {}
    for line in stream.splitlines():
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if m.get("type") == "system" and m.get("subtype") == "init":
            meta["key_source"], meta["model"], meta["version"] = m.get("apiKeySource"), m.get("model"), m.get("claude_code_version")
        message = m.get("message")
        content = message.get("content") if isinstance(message, dict) else None
        for block in content if isinstance(content, list) else []:
            if not isinstance(block, dict):
                continue
            if block.get("type") == "tool_use":
                by_id[block["id"]] = call = {"tool": block["name"], "input": block["input"], "output": "", "error": False}
                calls.append(call)
            elif block.get("type") == "tool_result" and block.get("tool_use_id") in by_id:
                out = block.get("content")
                out = out if isinstance(out, str) else "\n".join(b.get("text", "") if isinstance(b, dict) else str(b) for b in out or [])
                by_id[block["tool_use_id"]].update(output=out, error=bool(block.get("is_error")))
        if m.get("type") == "result":
            u = m.get("usage", {})
            final = m.get("result") or ""
            meta |= {"turns": m.get("num_turns"), "list_price_usd": m.get("total_cost_usd"), "output_tokens": u.get("output_tokens"), "failed": m.get("is_error")}
    return calls, final, meta


def answered(stream: Path) -> bool:
    """Whether the agent gave its last answer. After an answer, a command it left in
    the background can wake it again, so give that a minute without news."""
    text = stream.read_text()
    if '"type":"result"' not in text:
        return False
    return "running in background with ID" not in text or time.time() - stream.stat().st_mtime > 60


def run_trial(job: dict, template: Path, root: Path, args) -> dict:
    case = CASES / job["case"]
    spec = tomllib.loads((case / "case.toml").read_text())
    trial = root / f"{job['case']}-{job['prompt']}-{job['n']}"
    record = {**job, "label": args.label, "effort": args.effort}
    started = time.time()
    try:
        record["owner_setup"] = (template / "owner").read_text() or None
        env = prepare_trial(template, trial, case, spec.get("node_modules", False))
        prompt = (case / f"{job['prompt']}.md").read_text()
        argv = [
            "/usr/bin/sandbox-exec", "-p", sandbox_profile(trial), CLAUDE, "-p", prompt, "--model", job["model"], "--effort", args.effort,
            "--output-format", "stream-json", "--verbose", "--no-session-persistence", "--setting-sources", "user,project",
            "--settings", settings(trial, spec.get("stubbed_builds", False)), "--strict-mcp-config", "--mcp-config", '{"mcpServers":{}}',
            "--permission-mode", "bypassPermissions", "--append-system-prompt-file", str(HERE / "env" / "system-prompt.md"),
            "--disallowedTools", "WebFetch", "WebSearch", "AskUserQuestion", "Agent",
        ]
        # The prompt file sits in the real home, which the sandbox blocks.
        shutil.copy2(HERE / "env" / "system-prompt.md", trial / "tmp" / "system-prompt.md")
        argv[argv.index("--append-system-prompt-file") + 1] = str(trial / "tmp" / "system-prompt.md")
        with open(trial / "stream.jsonl", "w") as out, open(trial / "stderr.txt", "w") as err:
            p = subprocess.Popen(argv, cwd=trial / "repo", env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=err, start_new_session=True)
            deadline = time.time() + spec.get("timeout_s", 600)
            try:
                while p.poll() is None and not answered(trial / "stream.jsonl"):
                    if time.time() > deadline:
                        record["timed_out"] = True
                        break
                    time.sleep(1)
            finally:
                try:
                    os.killpg(p.pid, signal.SIGKILL)  # also ends dev servers the agent left running
                except (ProcessLookupError, PermissionError):  # macOS answers EPERM for a group that just ended
                    pass
        calls, final, meta = parse((trial / "stream.jsonl").read_text())
        record |= meta
        if meta.get("key_source") != "none":
            raise RuntimeError(f"apiKeySource is {meta.get('key_source')}, expected none (the subscription)")
        if meta.get("failed") or not final and not record.get("timed_out"):
            raise RuntimeError(f"claude failed: {final[:300]} {(trial / 'stderr.txt').read_text()[-500:]}")
        module_spec = importlib.util.spec_from_file_location(f"check_{job['case'].replace('-', '_')}", case / "check.py")
        module = importlib.util.module_from_spec(module_spec)
        module_spec.loader.exec_module(module)
        result = module.check(Trial(trial, trial / "repo", env, job["prompt"], calls, final))
        checks = {k: v if isinstance(v, tuple) else (v, "") for k, v in result.items()}
        checks["gave an answer in time"] = (not record.get("timed_out"), "")
        record["checks"] = {k: bool(v[0]) for k, v in checks.items()}
        record["notes"] = {k: str(v[1])[:400] for k, v in checks.items() if v[1]}
        record["calls"], record["failed_calls"] = len(calls), sum(c["error"] for c in calls)
        if args.keep:
            keep = Path(args.keep) / args.label
            keep.mkdir(parents=True, exist_ok=True)
            shutil.copy2(trial / "stream.jsonl", keep / f"{trial.name}.jsonl")
            (keep / f"{trial.name}.final.md").write_text(final)
    except Exception as e:  # one broken trial must not lose the others
        record["error"] = f"{type(e).__name__}: {e}"[:800]
    finally:
        record["seconds"] = round(time.time() - started)
        shutil.rmtree(trial, ignore_errors=True)
    return record


# --------------------------------------------------------------------------
# Commands
# --------------------------------------------------------------------------


def case_names(patterns: list[str]) -> list[str]:
    names = sorted(p.parent.name for p in CASES.glob("*/case.toml"))
    return [n for n in names if not patterns or any(p in n for p in patterns)]


def cmd_run(args) -> None:
    args.label = args.label or f"{(args.ref or 'worktree').replace('/', '-')}-{time.strftime('%m%d-%H%M%S')}"
    out = Path(args.out or HERE / "results" / f"{args.label}.jsonl")
    if out.exists():
        raise SystemExit(f"{out} exists. Use another --label, so that two versions do not mix in one score.")
    out.parent.mkdir(parents=True, exist_ok=True)
    jobs = [
        {"case": c, "prompt": p, "n": n, "model": args.model}
        for n in range(args.runs) for c in case_names(args.case) for p in args.prompts.split(",") if (CASES / c / f"{p}.md").exists()
    ]
    if shutil.disk_usage("/").free < 30 * 2**30:  # the build floor in AGENTS.md
        raise SystemExit("Less than 30 GB free. Run `pnpm run clean:target` first.")
    root = Path(tempfile.mkdtemp(prefix="agent-evals-", dir=args.workdir)).resolve()
    try:
        require_subscription(root)
        modules = any(tomllib.loads((CASES / j["case"] / "case.toml").read_text()).get("node_modules") for j in jobs)
        template = build_template(root, args.ref, modules, args.owner_setup)
        print(f"{len(jobs)} trials, {args.jobs} at a time, {args.label}, {args.model}", flush=True)
        with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool, out.open("a") as f:
            for done in concurrent.futures.as_completed([pool.submit(run_trial, j, template, root, args) for j in jobs]):
                r = done.result()
                f.write(json.dumps(r) + "\n")
                f.flush()
                failed = [k for k, v in r.get("checks", {}).items() if not v]
                print(f"{r['case']}/{r['prompt']}#{r['n']} {r['seconds']}s", r.get("error") or ("pass" if not failed else f"FAIL {failed}"), flush=True)
    finally:
        shutil.rmtree(root, ignore_errors=True)
    cmd_report(argparse.Namespace(files=[str(out)]))


def summarize(path: str) -> dict:
    cells: dict = {}
    for line in Path(path).read_text().splitlines():
        r = json.loads(line)
        cell = cells.setdefault((r["case"], r["prompt"]), {"runs": 0, "passed": 0, "score": 0.0, "errors": 0, "checks": {}})
        if "checks" not in r:
            cell["errors"] += 1
            continue
        cell["runs"] += 1
        cell["passed"] += all(r["checks"].values())
        cell["score"] += sum(r["checks"].values()) / len(r["checks"])
        for k, v in r["checks"].items():
            good, total = cell["checks"].get(k, (0, 0))
            cell["checks"][k] = (good + v, total + 1)
    return cells


def cmd_report(args) -> None:
    runs = [(Path(f).stem, summarize(f)) for f in args.files]
    keys = sorted({k for _, cells in runs for k in cells})
    print("\n| Case | Prompt | " + " | ".join(name for name, _ in runs) + " |\n| --- | --- |" + " --- |" * len(runs))
    for key in keys:
        row = []
        for _, cells in runs:
            c = cells.get(key)
            row.append(f"{c['passed']}/{c['runs']}" + (f" (+{c['errors']} errors)" if c["errors"] else "") if c else "-")
        print(f"| {key[0]} | {key[1]} | " + " | ".join(row) + " |")
    for name, cells in runs:
        total, errors = (sum(c[k] for c in cells.values()) for k in ("runs", "errors"))
        print(f"\n{name}: {sum(c['passed'] for c in cells.values())}/{total} trials pass every check; "
              f"mean check score {100 * sum(c['score'] for c in cells.values()) / max(total, 1):.0f}%" + (f"; not scored because of an error: {errors}" if errors else ""))
        for key in keys:
            for check, (good, n) in (cells.get(key) or {"checks": {}})["checks"].items():
                if good < n:
                    print(f"  {key[0]}/{key[1]}: {check} {good}/{n}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(required=True)
    run = sub.add_parser("run")
    run.add_argument("--ref", help="project files of this commit; default: this checkout with its uncommitted edits")
    run.add_argument("--case", action="append", default=[], help="part of a case name; repeat for more")
    run.add_argument("--prompts", default="prompt,holdout")
    run.add_argument("--runs", type=int, default=3)
    run.add_argument("--jobs", type=int, default=3, help="trials at once")
    run.add_argument("--model", default="claude-opus-5-6")
    run.add_argument("--effort", default="medium")
    run.add_argument("--label")
    run.add_argument("--out")
    run.add_argument("--keep", help="folder for transcripts; keep it outside the repo")
    run.add_argument("--workdir")
    run.add_argument("--no-owner-setup", dest="owner_setup", action="store_false", help="leave out ~/.claude/CLAUDE.md and your own skills")
    run.set_defaults(func=cmd_run)
    report = sub.add_parser("report")
    report.add_argument("files", nargs="+")
    report.set_defaults(func=cmd_report)
    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
