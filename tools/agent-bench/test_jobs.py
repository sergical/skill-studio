"""The job scorers on a real realistic home: the job done right passes, and
the mistakes an agent makes most often fail. Run:
python3 -m unittest discover -s tools/agent-bench -p 'test_*.py'"""

import shutil
import tempfile
import unittest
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
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.home = self.tmp / "home"
        self.truth = realistic_home.build(self.home, NOW)
        self.start = jobs.snapshot(self.home, self.truth["projects"])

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
        texts = {n: (self.home / ".agents/skills" / n / "SKILL.md").read_text() for n in self.truth["broken"]}
        broken = {n: texts[n] if n != name else old for n in texts}
        result = jobs.score_fix(self.start, self.end(), broken, texts)
        self.assertEqual(result["repaired"], 1)
        self.assertFalse(result["success"])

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
                  "unused": len(t["unused"])}
        self.assertTrue(jobs.score_cleanup(answer, t)["success"])
        self.assertFalse(jobs.score_cleanup({**answer, "duplicates": t["duplicates"][:2]}, t)["success"])


class CallMetrics(unittest.TestCase):
    def test_a_failed_call_and_a_write_redone_with_another_tool_are_wrong(self):
        def call(tool, targets, writes, error=False):
            return {"tool": tool, "targets": set(targets), "writes": writes, "error": error}

        calls = [call("mcp:library", [], False),
                 call("mcp:turn_off_check", ["a"], False),
                 call("mcp:turn_off_for_agent", ["a"], True),
                 call("mcp:park", ["b"], True, error=True),
                 call("mcp:invocation", ["c"], True),
                 call(None, [], False),
                 call("mcp:turn_off_for_agent", ["c"], True)]
        self.assertEqual(jobs.wrong_calls(calls), 2)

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
        self.assertEqual([(c["tool"], c["targets"], c["writes"], c["error"]) for c in calls],
                         [("cli:park", {"foo"}, True, False), ("mcp:park", {"foo"}, True, True)])
        self.assertEqual(size, 2 + 4)


if __name__ == "__main__":
    unittest.main()
