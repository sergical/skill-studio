"""Random add, update, park, repo switch, remove and undo through the built CLI and the real
`npx skills`, in a throwaway home, checking two rules after every command:

1. A folder the user made is never changed without asking.
2. One undo puts back everything the command changed.

    cargo build --workspace --all-features --bins
    python3 tools/random-ops.py --cli target/debug/skill-studio

It only runs the CLI and reads files, so it works on any build that keeps the
commands `add`, `pack add`, `update`, `park`, `turn-off`, `turn-on`, `remove`
and `undo`. Each seed is one sequence in its own home. A failure prints the
seed and every command of the sequence;
`--seed N` runs that sequence again. Without `--seed`, the fixed seeds run
first and random ones follow until `--seconds` is used up.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import random
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("perf_writes", HERE / "perf-writes.py")
pw = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(pw)

# What the pack publishes, and the names a person may type for them. The
# `skills` tool reads `-`, `_` and spaces in a name as the same.
PACK_SKILLS = ["alpha", "beta", "core_test"]
ASKED_NAMES = ["alpha", "beta", "core_test", "core-test"]
USER_NAMES = ["alpha", "core_test", "core-test", "my-notes"]
FIXED_SEEDS = [1, 2, 3, 4]
STEPS_PER_SEED = 10
LOCK_FILES = {".agents/.skill-lock.json", "skills-lock.json"}
LOCK_TIMES = {"installedAt", "updatedAt"}
# Skill Studio's own records and recovery copies, kept beside the skills. Its
# settings file is skipped below.
OWN_FOLDERS = {"skill-studio-journal", ".skill-studio-quarantine"}
# A command may say no: the name is taken, or it fits more than one copy. Any
# other failure, such as a crash or an answer that is not JSON, breaks a run.
REFUSALS = {"invalid_request", "ambiguous_target"}


class RuleBroken(Exception):
    pass


def skill_text(name, revision):
    return f"---\nname: {name}\ndescription: Random-ops skill {name}.\n---\nRevision {revision}.\n"


class Pack:
    def __init__(self, root):
        self.root, self.revision = root, 0
        self.env = pw.clean_env(root / "setup-home")
        (root / "setup-home").mkdir()
        self.work = root / "work"
        self.write()
        pw.git(self.env, "init", "-q", "-b", "main", str(self.work))
        pw.git(self.env, "-C", str(self.work), "add", "-A")
        pw.git(self.env, "-C", str(self.work), "commit", "-q", "-m", "revision 0")
        self.bare = root / "srv" / "pack.git"
        pw.git(self.env, "clone", "-q", "--bare", str(self.work), str(self.bare))

    def write(self):
        for name in PACK_SKILLS:
            folder = self.work / "skills" / name
            folder.mkdir(parents=True, exist_ok=True)
            (folder / "SKILL.md").write_text(skill_text(name, self.revision))

    def bump(self):
        self.revision += 1
        self.write()
        pw.git(self.env, "-C", str(self.work), "commit", "-q", "-am", f"revision {self.revision}")
        pw.git(self.env, "-C", str(self.work), "push", "-q", str(self.bare), "main")


def same_name(a, b):
    def fold(name):
        return name.lower().replace("_", "-").replace(" ", "-")
    return fold(a) == fold(b)


def event_ids(answer):
    """Every change a command recorded, wherever its answer names it. The
    `undo` of a compact answer names all of them at once."""
    if isinstance(answer, dict):
        if isinstance(answer.get("undo"), str):
            return {answer["undo"]}
        found = {answer["event_id"]} if isinstance(answer.get("event_id"), str) else set()
        return found.union(*(event_ids(value) for value in answer.values()))
    if isinstance(answer, list):
        return set().union(*(event_ids(value) for value in answer))
    return set()


class Sequence:
    def __init__(self, cli, root, source, pack, warm, seed, verbose):
        self.cli, self.source, self.pack, self.seed = cli, source, pack, seed
        self.verbose = verbose
        self.random = random.Random(seed)
        self.home = root / f"home-{seed}"
        self.project = root / f"project-{seed}"
        self.home.mkdir()
        self.project.mkdir()
        self.env = pw.clean_env(self.home)
        self.env["SKILL_STUDIO_TELEMETRY"] = "0"
        pw.warm_cache(self.home, warm, self.env)
        self.user_made = {}
        self.changed = self.undone = 0
        self.log = []

    # The places a skill folder can be, as (scope, agent) -> folder.
    def skill_roots(self):
        return {
            ("global", "universal"): self.home / ".agents/skills",
            ("global", "claude-code"): self.home / ".claude/skills",
            ("project", "universal"): self.project / ".agents/skills",
            ("project", "claude-code"): self.project / ".claude/skills",
        }

    def run(self, *args):
        done = subprocess.run(
            [str(self.cli), *args, "--project", str(self.project), "--home", str(self.home),
             "--json"], env=self.env, capture_output=True, text=True, check=False)
        try:
            answer = json.loads(done.stdout)
        except json.JSONDecodeError:
            answer = {"status": "no JSON", "errors": [done.stdout[-300:], done.stderr[-300:]]}
        if "status" not in answer:  # a compact answer: `failed` stopped halfway
            error = answer.get("error") or answer.get("failed")
            answer |= {"status": "error" if error else "ok", "errors": [error] if error else []}
        self.log.append(f"skill-studio {' '.join(args)}  -> {answer.get('status')}"
                        f" {json.dumps(answer.get('errors'))[:200] if answer.get('status') != 'ok' else ''}")
        if self.verbose:
            print("   ", self.log[-1], flush=True)
        codes = {error.get("code") if isinstance(error, dict) else None
                 for error in answer.get("errors") or [None]}
        if answer.get("status") != "ok" and not codes <= REFUSALS:
            raise RuleBroken(f"`{' '.join(args[:2])}` failed in a way that is not a refusal: "
                             f"{json.dumps(answer.get('errors'))[:400]}")
        return answer

    def note(self, text):
        self.log.append(text)
        if self.verbose:
            print("   ", text, flush=True)

    def snapshot(self):
        """Every file a person would call theirs or their tools': not Skill
        Studio's own history, not npm's cache, and no empty folder outside
        the parked ones."""
        files = {}
        skill_roots = set(self.skill_roots().values())
        for top in (self.home, self.project):
            for folder, dirs, names in os.walk(top):
                relative = Path(folder).relative_to(top.parent)
                if top == self.home and folder == str(top):
                    dirs[:] = [d for d in dirs if d not in {".npm", ".npm-global", ".skill-studio"}]
                    names = [n for n in names if n not in {".npmrc", ".gitconfig"}]
                dirs[:] = [d for d in dirs if d not in OWN_FOLDERS]
                for name in dirs:
                    path = Path(folder) / name
                    if path.is_symlink():
                        files[str(relative / name)] = f"link to {os.readlink(path)}"
                    elif Path(folder) in skill_roots or "skills-parked" in path.parts:
                        files[str(relative / name)] = "folder"
                for name in names:
                    path = Path(folder) / name
                    key = str(relative / name)
                    inside = str(Path(key).relative_to(top.name))
                    if inside == ".agents/skill-studio.json":
                        continue
                    if path.is_symlink():
                        files[key] = f"link to {os.readlink(path)}"
                    elif inside in LOCK_FILES:
                        lock = json.loads(path.read_text())
                        for skill, row in lock.get("skills", {}).items():
                            kept = {k: "a time" if k in LOCK_TIMES else v for k, v in row.items()}
                            files[f"{key}#{skill}"] = json.dumps(kept, sort_keys=True)
                            files[f"{key}#version"] = str(lock.get("version"))
                    else:
                        files[key] = hashlib.sha256(path.read_bytes()).hexdigest()
        return files

    @staticmethod
    def folder_state(folder):
        """Every entry of a folder with its kind and content."""
        if folder.is_symlink() or not folder.is_dir():
            return "gone or replaced"
        state = {}
        for path in sorted(folder.rglob("*")):
            name = str(path.relative_to(folder))
            if path.is_symlink():
                state[name] = f"link to {os.readlink(path)}"
            elif path.is_dir():
                state[name] = "folder"
            else:
                state[name] = hashlib.sha256(path.read_bytes()).hexdigest()
        return state

    def check_user_made(self, after):
        for folder, state in self.user_made.items():
            if self.folder_state(folder) != state:
                raise RuleBroken(f"`{after}` changed a folder the user made and did not ask to "
                                 f"change: {folder}")

    def installed(self):
        """Skill folders that an add wrote, as (scope, agent, name)."""
        found = []
        for (scope, agent), root in self.skill_roots().items():
            if root.is_dir():
                for folder in sorted(root.iterdir()):
                    if folder.name not in OWN_FOLDERS and folder not in self.user_made:
                        found.append((scope, agent, folder.name))
        return found

    def write_lock_rows(self):
        """`npx skills` writes no lock row for a loopback git URL; without the
        row a skill has no source, so update and remove skip it. Writes the
        rows it writes for a remote git source."""
        lock = self.home / ".agents/.skill-lock.json"
        rows = json.loads(lock.read_text())["skills"] if lock.exists() else {}
        names = [name for scope, agent, name in self.installed()
                 if (scope, agent) == ("global", "universal") and name not in rows]
        if names:
            pw.write_lock_rows(self.home, names, self.source,
                               pw.skills_folder_hashes(self.home, names))

    def user_makes_a_folder(self):
        root = self.random.choice(list(self.skill_roots().values()))
        folder = root / self.random.choice(USER_NAMES)
        if folder.exists() or folder.is_symlink():
            return
        folder.mkdir(parents=True)
        (folder / "SKILL.md").write_text(skill_text(folder.name, "mine"))
        (folder / "notes.md").write_text("my notes\n")
        self.user_made[folder] = self.folder_state(folder)
        self.note(f"the user makes {folder.relative_to(self.home.parent)}")

    def change(self, *args, gives_up=None):
        """Runs one command that may change files, then half the time undoes
        it and checks that every file is as before. `gives_up` is a folder of
        the user's that the command is asked to remove."""
        before = self.snapshot()
        mine = self.user_made.pop(gives_up, None)
        answer = self.run(*args)
        if gives_up and (answer.get("status") == "ok") == gives_up.exists():
            raise RuleBroken(f"`{' '.join(args)}` answered {answer.get('status')}, and {gives_up} "
                             f"{'stays' if gives_up.exists() else 'is gone'}")
        if gives_up and gives_up.exists():
            self.user_made[gives_up] = mine
        shown = " ".join(args[:2])
        self.check_user_made(shown)
        events = sorted(event_ids(answer), reverse=True)
        wrote = self.snapshot() != before
        if answer.get("status") != "ok" or not events or self.random.random() < 0.5:
            if answer.get("status") == "ok":
                self.changed += wrote
                self.write_lock_rows()
            return
        # One `undo` takes back the whole command, and so does undoing each change.
        whole = self.random.random() < 0.5
        for event in [None] if whole else events:
            self.undo(shown, *([event] if event else []))
            if gives_up:
                self.user_made[gives_up] = mine
            self.check_user_made(f"undo of {shown}")
        self.undone += wrote
        self.check_same(before, f"Undo of `{shown}`")
        if whole and wrote and self.random.random() < 0.5:
            # The next one does it all again, and the one after takes it back.
            if gives_up:
                del self.user_made[gives_up]
            self.undo(shown)
            if self.snapshot() == before:
                raise RuleBroken(f"Redo of `{shown}` changed nothing")
            self.undo(shown)
            if gives_up:
                self.user_made[gives_up] = mine
            self.check_same(before, f"Undo, redo and undo of `{shown}`")

    def undo(self, shown, *event):
        undone = self.run("undo", *event)
        if undone.get("status") != "ok":
            raise RuleBroken(f"Undo of `{shown}` failed: {json.dumps(undone.get('errors'))}")

    def check_same(self, before, what):
        after = self.snapshot()
        if after != before:
            lines = [f"  {key}: {before.get(key, 'absent')[:60]} -> {after.get(key, 'absent')[:60]}"
                     for key in sorted(set(before) | set(after)) if before.get(key) != after.get(key)]
            raise RuleBroken(f"{what} did not put everything back:\n" + "\n".join(lines))

    def tracked(self):
        """Installed skills that have a source, so update and remove act on them."""
        mine = {folder.name for folder in self.user_made}
        return sorted({name for scope, agent, name in self.installed()
                       if (agent == "universal" or (scope, agent) == ("project", "claude-code"))
                       and not any(same_name(name, other) for other in mine)})

    def step(self):
        kinds = {"folder": 2, "add": 4, "pack": 2}
        if self.tracked():
            kinds.update(update=3, remove=3, park=2)
        if self.user_made:
            kinds["remove-mine"] = 2
        project_skills = [name for scope, agent, name in self.installed()
                          if (scope, agent) == ("project", "universal")]
        if project_skills:
            kinds["switch"] = 3
        kind = self.random.choices(list(kinds), list(kinds.values()))[0]
        if kind == "folder":
            self.user_makes_a_folder()
        elif kind == "add":
            args = ["add", self.source, "--name", self.random.choice(ASKED_NAMES)]
            if self.random.random() < 0.3:
                args += ["--agent", "claude-code"]
            if self.random.random() < 0.3:
                args += ["--project-path", str(self.project)]
            self.change(*args)
        elif kind == "pack":
            self.change("pack", "add", self.source)
        elif kind == "remove-mine":
            folder = self.random.choice(list(self.user_made))
            (scope, agent) = next(key for key, root in self.skill_roots().items()
                                  if root == folder.parent)
            place = scope if scope == "global" else f"project:{self.project.name}"
            where = place if agent == "universal" else f"{place}/{agent}"
            self.change("remove", folder.name, "--where", where, gives_up=folder)
        elif kind == "switch":
            name = self.random.choice(project_skills)
            config = self.project / ".pi/settings.json"
            settings = json.loads(config.read_text()) if config.exists() else {}
            off = f"!{name}" in settings.get("skills", [])
            self.change("turn-on" if off else "turn-off", name, "--agent", "pi")
        elif kind == "update":
            self.pack.bump()
            self.note(f"upstream publishes revision {self.pack.revision}")
            self.change("update", "--all")
        else:
            self.change(kind, self.random.choice(self.tracked()))

    def play(self):
        for _ in range(STEPS_PER_SEED):
            self.step()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cli", type=Path, required=True, help="built skill-studio CLI")
    parser.add_argument("--seed", type=int, action="append", help="run only this sequence")
    parser.add_argument("--seconds", type=float, default=40,
                        help="keep starting random sequences until this much time has passed")
    parser.add_argument("--verbose", action="store_true", help="print every command as it runs")
    args = parser.parse_args()
    cli = args.cli.resolve()
    started = time.monotonic()
    played = changed = undone = 0
    with tempfile.TemporaryDirectory(prefix="skill-studio-random-ops-") as tmp:
        root = Path(tmp)
        pack = Pack(root)
        server, base = pw.serve_git(root / "srv")
        seeds = list(args.seed or FIXED_SEEDS)
        try:
            while seeds:
                seed = seeds.pop(0)
                sequence = Sequence(cli, root, f"{base}/pack.git", pack, root / "warm", seed,
                                    args.verbose)
                if args.verbose:
                    print(f"seed {seed}", flush=True)
                try:
                    sequence.play()
                except RuleBroken as broken:
                    print(f"FAILED, seed {seed}: {broken}\n\nThe sequence:")
                    print("\n".join(f"  {line}" for line in sequence.log))
                    print(f"\nRun it again: python3 tools/random-ops.py --cli {args.cli} "
                          f"--seed {seed} --verbose")
                    return 1
                played += 1
                changed += sequence.changed
                undone += sequence.undone
                if not seeds and not args.seed and time.monotonic() - started < args.seconds:
                    seeds.append(random.SystemRandom().randrange(10**9))
        finally:
            server.shutdown()
    if not args.seed and (changed < played or undone < played):
        print(f"FAILED: {played} sequences kept only {changed} changes and undid {undone}; "
              "the commands are refused too often to prove anything.")
        return 1
    print(f"{played} sequences of {STEPS_PER_SEED} steps kept both rules: {changed} changes "
          f"kept, {undone} undone ({time.monotonic() - started:.0f} s).")
    return 0


if __name__ == "__main__":
    sys.exit(main())
