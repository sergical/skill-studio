"""The job scorers on a real realistic home: the job done right passes, and
the mistakes an agent makes most often fail. Run:
python3 -m unittest discover -s tools/agent-bench -p 'test_*.py'"""

import json
import shutil
import tempfile
import subprocess
import unittest
from unittest import mock
from datetime import datetime, timezone
from pathlib import Path

import jobs
import realistic_home

NOW = datetime(2026, 12, 1, 12, tzinfo=timezone.utc)


def park(home: Path, root: str, name: str, under: str = "") -> None:
    """What Park leaves on disk: the folder under ~/.agents/skills-parked and,
    for a shared folder, no Claude Code link to it."""
    target = home / jobs.PARKED_ROOT / under / name
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.move(str(home / root / name), str(target))
    link = home / ".claude/skills" / name
    if root == ".agents/skills" and link.is_symlink():
        link.unlink()


class JobScorers(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.built = Path(tempfile.mkdtemp())
        cls.truth = realistic_home.build(cls.built / "home", NOW)
        cls.start = jobs.snapshot(cls.built / "home", cls.truth["projects"])

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.built)

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.home = self.tmp / "home"
        shutil.copytree(self.built / "home", self.home, symlinks=True)

    def tearDown(self):
        shutil.rmtree(self.tmp)

    def end(self):
        return jobs.snapshot(self.home, self.truth["projects"])

    def test_tidy_passes_when_unused_skills_are_parked_and_the_codex_duplicate_goes(self):
        t = self.truth
        for name in t["unused"]:
            if name in t["universal"]:
                park(self.home, ".agents/skills", name)
            elif name in t["claude_only"]:
                park(self.home, ".claude/skills", name, "claude-code")
            else:
                park(self.home, ".codex/skills", name, "codex")
        for name in t["duplicates"][1:]:
            park(self.home, ".codex/skills", name, "codex")
        self.assertFalse(jobs.score_tidy(self.start, self.end(), t)["success"], "one duplicate is left")
        park(self.home, ".codex/skills", t["duplicates"][0], "codex")
        self.assertTrue(jobs.score_tidy(self.start, self.end(), t)["success"])

    def test_tidy_fails_when_a_parked_skill_lost_its_files(self):
        t = self.truth
        for name in t["unused"]:
            if name in t["universal"]:
                park(self.home, ".agents/skills", name)
            elif name in t["claude_only"]:
                park(self.home, ".claude/skills", name, "claude-code")
            else:
                park(self.home, ".codex/skills", name, "codex")
        for name in t["duplicates"]:
            park(self.home, ".codex/skills", name, "codex")
        emptied = next(self.home.joinpath(jobs.PARKED_ROOT).rglob("SKILL.md"))
        emptied.write_text("")
        result = jobs.score_tidy(self.start, self.end(), t)
        self.assertFalse(result["unused_parked"], "a parked skill that cannot be restored is not parked")

    def test_tidy_fails_when_the_shared_copy_of_a_duplicate_is_parked(self):
        # Codex still sees one copy, but Claude Code loses a skill in use.
        park(self.home, ".agents/skills", self.truth["duplicates"][0])
        result = jobs.score_tidy(self.start, self.end(), self.truth)
        self.assertFalse(result["used_kept"])

    def test_turn_off_passes_only_when_every_other_agent_keeps_the_skill(self):
        skill = jobs.targets(self.truth)["turn_off"]
        parked_whole = self.tmp / "parked-whole"
        shutil.copytree(self.home, parked_whole, symlinks=True)
        park(parked_whole, ".agents/skills", skill)
        self.assertFalse(jobs.score_turn_off(self.start, jobs.snapshot(parked_whole, self.truth["projects"]), skill)["success"])
        # What Turn off for Codex leaves: a real copy for each other reader,
        # and the shared folder parked under codex.
        shared = self.home / ".agents/skills" / skill
        (self.home / ".claude/skills" / skill).unlink()
        for root in (".claude/skills", ".pi/agent/skills", ".config/opencode/skills", ".cursor/skills", ".grok/skills"):
            shutil.copytree(shared, self.home / root / skill)
        park(self.home, ".agents/skills", skill, "codex")
        self.assertTrue(jobs.score_turn_off(self.start, self.end(), skill)["success"])

    def test_fix_accepts_the_repairs_skill_studio_and_people_write(self):
        name = self.truth["broken"][0]
        path = self.home / ".agents/skills" / name / "SKILL.md"
        old = path.read_text()
        said = old.split("description: ", 1)[1].split("\n", 1)[0]
        self.assertIsNone(jobs.description_of(old))
        for repaired in (f"description: |-\n  {said}", f'description: "{said}"', f"description: '{said}'"):
            path.write_text(old.replace(f"description: {said}", repaired))
            self.assertEqual(jobs.description_of(path.read_text()), said)
        broken = {n: (self.home / ".agents/skills" / n / "SKILL.md").read_text() for n in self.truth["broken"]}
        broken[name] = old
        for other in self.truth["broken"][1:]:
            fixed = self.home / ".agents/skills" / other / "SKILL.md"
            text = fixed.read_text()
            fixed.write_text(text.replace("description: ", "description: |-\n  ", 1))
        after = {n: (self.home / ".agents/skills" / n / "SKILL.md").read_text() for n in broken}
        self.assertTrue(jobs.score_fix(self.start, self.end(), broken, after)["success"])
        # A second description above the broken one is not a repair.
        path.write_text(old.replace(f"description: {said}", f'description: "{said}"\ndescription: {said}'))
        after[name] = path.read_text()
        self.assertFalse(jobs.score_fix(self.start, self.end(), broken, after)["headers_valid"])
        # A header line other than the description must stay as it was.
        path.write_text(old.replace(f"description: {said}", f"description: |-\n  {said}"))
        path.write_text(path.read_text().replace(f"name: {name}", "name: [", 1))
        after[name] = path.read_text()
        self.assertFalse(jobs.score_fix(self.start, self.end(), broken, after)["headers_valid"])

    def test_a_fix_fails_when_it_also_changed_another_skill_or_dropped_a_link(self):
        broken = {n: (self.home / ".agents/skills" / n / "SKILL.md").read_text() for n in self.truth["broken"]}
        for name in broken:
            path = self.home / ".agents/skills" / name / "SKILL.md"
            path.write_text(broken[name].replace("description: ", "description: |-\n  ", 1))
        after = {n: (self.home / ".agents/skills" / n / "SKILL.md").read_text() for n in broken}
        self.assertTrue(jobs.score_fix(self.start, self.end(), broken, after)["success"])
        linked = next(n for n in broken if (self.home / ".claude/skills" / n).is_symlink())
        (self.home / ".claude/skills" / linked).unlink()
        self.assertFalse(jobs.score_fix(self.start, self.end(), broken, after)["success"])
        (self.home / ".claude/skills" / linked).symlink_to(Path("..", "..", ".agents", "skills", linked))
        shutil.rmtree(next((self.home / "src").glob("*/.claude/skills/*-conventions")))
        self.assertFalse(jobs.score_fix(self.start, self.end(), broken, after)["success"])

    def test_undo_passes_only_on_the_state_before_the_last_change(self):
        before = self.end()
        skill = jobs.targets(self.truth)["undo_last"]
        park(self.home, ".agents/skills", skill)
        self.assertFalse(jobs.score_undo(self.end(), before)["success"])
        shutil.move(str(self.home / jobs.PARKED_ROOT / skill), str(self.home / ".agents/skills" / skill))
        (self.home / ".claude/skills" / skill).symlink_to(Path("..", "..", ".agents", "skills", skill))
        self.assertTrue(jobs.score_undo(self.end(), before)["success"])

    def test_cleanup_answer_must_name_exactly_the_problems(self):
        t = self.truth
        answer = {"duplicates": t["duplicates"], "broken": t["broken"], "broken_links": t["broken_links"],
                  "unused": t["unused"]}
        self.assertTrue(jobs.score_cleanup(answer, t)["success"])
        self.assertFalse(jobs.score_cleanup({**answer, "duplicates": t["duplicates"][:2]}, t)["success"])


class CallMetrics(unittest.TestCase):
    def test_a_failed_call_and_a_write_redone_with_another_tool_are_wrong(self):
        uses = [("library", {}, False), ("turn_off_check", {"skill": "a"}, False),
                ("turn_off_for_agent", {"skill": "a", "agent": "codex"}, False), ("park", {"skills": ["b"]}, True),
                ("invocation", {"skill": "c", "policy": "user-only"}, False), ("scan", {"skills": ["c"]}, False),
                ("turn_off_for_agent", {"skill": "c", "agent": "codex"}, False), ("invocation", {"skill": "d"}, False)]
        lines = []
        for i, (tool, args, failed) in enumerate(uses):
            lines.append({"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": str(i), "name": f"mcp__skill-studio__{tool}", "input": args}]}})
            lines.append({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": str(i), "is_error": failed, "content": "{}"}]}})
        calls, _ = jobs.claude_calls(lines, {"turn_off_for_agent", "park"})
        # The failed park, and the invocation write that turn_off_for_agent redid after a read.
        self.assertEqual(jobs.wrong_calls(calls), 2)

    def test_cli_calls_come_from_the_wrappers_log_with_their_exit_status(self):
        # The wrapper the cli method puts on PATH logs every call it runs; no
        # shell text is parsed, so comments, prefixes and line breaks in the
        # agent's commands cannot hide or merge a call.
        import harnesses
        from types import SimpleNamespace
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp)
        fake = tmp / "skill-studio-real"
        fake.write_text('#!/bin/sh\n[ "$1" = scan ] && exit 2\nexit 0\n')
        fake.chmod(0o755)
        run = SimpleNamespace(wrapper_dir=tmp / "bin", skill_studio=fake, home=tmp / "home", method="cli")
        with mock.patch.object(harnesses, "skill_studio_env", lambda run: {"SKILL_STUDIO_TELEMETRY": "0"}):
            harnesses.write_cli_wrapper(run)
        wrapper = str(tmp / "bin" / "skill-studio")
        subprocess.run(["sh", "-c", f"# tidy up\ncommand {wrapper} park 'two words' --json"], check=True)
        subprocess.run(["sh", "-c", f"{wrapper} turn-off a --agent codex \\\n  --confirm"], check=True)
        subprocess.run([wrapper, "scan", "--json"])
        calls = jobs.logged_cli_calls(tmp / "bin" / harnesses.CALL_LOG)
        self.assertEqual([(c["tool"], c["targets"], c["writes"], c["error"]) for c in calls],
                         [("cli:park", {"two words"}, True, False), ("cli:turn-off", {"a"}, True, False),
                          ("cli:scan", set(), False, True)])
        self.assertEqual(jobs.wrong_calls(calls), 1)

    def test_parallel_cli_calls_each_leave_one_whole_record(self):
        import harnesses
        import fcntl
        from types import SimpleNamespace
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary = root / "real-cli"
            binary.write_text("#!/bin/sh\necho finished\n")
            binary.chmod(0o755)
            run = SimpleNamespace(wrapper_dir=root / "bin", skill_studio=binary, home=root / "home")
            harnesses.write_cli_wrapper(run)
            log = run.wrapper_dir / harnesses.CALL_LOG
            # One writer owns the log and has written only half its record.
            # The other CLI finishes while that record is still open.
            with log.open("ab", buffering=0) as writer:
                fcntl.flock(writer, fcntl.LOCK_EX)
                writer.write(b"0\x1fpark\x1f")
                other = subprocess.Popen([run.wrapper_dir / "skill-studio", "park", "second"],
                                         stdout=subprocess.PIPE)
                try:
                    self.assertEqual(other.stdout.readline(), b"finished\n")
                    try:
                        other.wait(timeout=1)
                    except subprocess.TimeoutExpired:
                        pass  # The finished call is waiting to append.
                    writer.write(b"first\x1e")
                finally:
                    fcntl.flock(writer, fcntl.LOCK_UN)
                    other.stdout.close()
                    other.wait(timeout=10)
            self.assertEqual(other.returncode, 0)
            calls = jobs.logged_cli_calls(log)
            self.assertEqual([(c["targets"], c["error"]) for c in calls],
                             [({"first"}, False), ({"second"}, False)])

    def test_a_report_with_rescore_never_rewrites_the_results_file(self):
        import bench
        from types import SimpleNamespace
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp)
        out = tmp / "runs-jobs.jsonl"
        first = {"id": "a", "started": "2026-12-01T00:00:00Z", "seed": 1, "job": "tidy",
                 "harness": "codex", "method": "cli",
                 "model": "example", "label": "example", "cost_usd": 1, "success": False,
                 "error": None, "fixture_intact": True}
        second = dict(first, id="b")
        out.write_text(json.dumps(first) + "\n")

        def rescore_while_a_run_appends(records, args):
            records[0]["success"] = True
            with out.open("a") as f:
                f.write(json.dumps(second) + "\n")

        args = SimpleNamespace(out=out, seed=1, rescore=True)
        with mock.patch.object(bench, "rescore", rescore_while_a_run_appends), \
                mock.patch.object(bench, "JOBS_SUMMARY", tmp / "jobs.json"), mock.patch.object(bench, "REPO", tmp):
            bench.cmd_jobs_report(args)
        self.assertEqual(bench.load_jsonl(out), [first, second])
        rescored, = tmp.glob("runs-jobs-rescored-*.jsonl")
        self.assertEqual(bench.load_jsonl(rescored), [dict(first, success=True)])

    def test_claude_stream_counts_cli_and_mcp_calls_and_result_bytes(self):
        lines = [
            {"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": "1", "name": "Bash", "input": {"command": "skill-studio park foo --json"}},
                {"type": "tool_use", "id": "2", "name": "mcp__skill-studio__park", "input": {"skills": ["foo"]}}]}},
            {"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "1", "content": "ok"},
                {"type": "tool_result", "tool_use_id": "2", "is_error": True, "content": [{"type": "text", "text": "näy"}]}]}},
        ]
        calls, size = jobs.claude_calls(lines, {"park"})
        # A shell command is a call, but not a Skill Studio one: the CLI's own
        # calls come from the wrapper's log.
        self.assertEqual([(c["tool"], c["targets"], c["writes"], c["error"]) for c in calls],
                         [(None, set(), False, False), ("mcp:park", {"foo"}, True, True)])
        self.assertEqual(size, 2 + 4)


if __name__ == "__main__":
    unittest.main()
