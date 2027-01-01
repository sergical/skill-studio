"""Check fixture repeatability and output-only answer extraction."""

import contextlib
import io
import json
import os
import tempfile
import unittest
from datetime import datetime, timezone
from pathlib import Path
from unittest.mock import patch
from types import SimpleNamespace

import answer_contracts as contracts
import fixture
from bench import score


class AnswerContractsTest(unittest.TestCase):
    def test_published_truth_and_scaled_traps(self):
        now = datetime(2026, 11, 14, 12, tzinfo=timezone.utc)
        with tempfile.TemporaryDirectory() as temp:
            out = Path(temp) / "fixture"
            old = fixture.build(out, now)
            self.assertEqual([old[k] for k in ("q1", "q2", "q4")], [36, 22, 6])
            self.assertEqual([r["uses"] for r in old["q3"]], [20, 15, 12, 10, 8])
            for task in fixture.TASKS:
                first = fixture.build(out, now, task, 40, 7)
                again = fixture.build(Path(temp) / "other", now, task, 40, 7)
                self.assertEqual(first, again)
                self.assertTrue(set(old["traps"]) <= set(first["traps"]))
                self.assertEqual(first["q1"], 40)
                self.assertFalse(any("truth" in p.name for p in out.rglob("*")))

    def test_inherited_paths_cannot_override_fixture(self):
        with patch.dict(os.environ, {"SKILL_STUDIO_FIXTURE": "/outside", "SKILL_STUDIO_PROJECT": "/outside",
                                     "CODEX_HOME": "/outside", "OPENCODE_DB": "/outside",
                                     "GROK_HOME": "/outside", "XDG_STATE_HOME": "/outside"}):
            env = contracts.environment(Path("/fixture/home"))
        self.assertFalse([k for k, v in env.items() if v == "/outside"])
        self.assertEqual(env["CODEX_HOME"], "/fixture/home/.codex")

    def test_baseline_regression_exits_nonzero(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for binary in ("skill-studio", "skill-studio-mcp"):
                path = root / "target/debug" / binary
                path.parent.mkdir(parents=True, exist_ok=True)
                path.touch()
            baseline = root / "baseline.json"
            baseline.write_text(json.dumps(["usage/q1/40/7/cli"]))
            args = SimpleNamespace(profile="debug", size=[40], seed=7, json_out=root / "result.json", check=True, update_baseline=False)
            truth = {"q1": 40, "q2": 1, "q3": [{"skill": "invented", "uses": 1}], "q4": 0}
            with patch.object(contracts, "BASELINE", baseline), patch.object(fixture, "build", return_value=truth), \
                 patch.object(contracts.subprocess, "run", return_value=SimpleNamespace(stdout=b'{"skills":[]}', returncode=0)), \
                 patch.object(contracts, "mcp_call", return_value={"structuredContent": {"skills": []}}), \
                 contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(contracts.run(args, score, {"usage": ("q1",)}, root), 1)
                args.update_baseline = True
                self.assertEqual(contracts.run(args, score, {"usage": ("q1",)}, root), 1)
                args.update_baseline = False
                # Saving the baseline during a regression must not turn the next check green.
                self.assertEqual(contracts.run(args, score, {"usage": ("q1",)}, root), 1)

    def test_extractors_use_returned_fields(self):
        cli = {"data": {"count": 2, "used": 1, "rows": [
            {"name": "invented", "uses": 8, "copies": {"codex": "changed", "pi": "link"}},
            {"name": "other", "uses": 0, "copies": {"grok-build": "old"}}]}}
        mcp = {"structuredContent": {"count": 2, "used": 1, "skills": [
            {"name": "invented", "uses": 8, "where": ["global/codex"]},
            {"name": "other", "uses": 0, "where": ["global/grok-build"]}]}}
        for answer in (lambda q: contracts.cli_answer(q, json.dumps(cli).encode()),
                       lambda q: contracts.mcp_answer(q, mcp)):
            self.assertEqual(answer("q1"), 2)
            self.assertEqual(answer("q2"), 1)
            self.assertEqual(answer("q3")[0], {"skill": "invented", "uses": 8})
            self.assertEqual(answer("u2"), [{"skill": "invented", "agent": "codex"},
                                            {"skill": "other", "agent": "grok-build"}])
            self.assertEqual(answer("s2"), ["invented", "other"])
        counts = {"null": 3, "acme/pack": 2}
        cli["page"] = {"counts": counts, "next_cursor": "0"}
        mcp["structuredContent"]["page"] = {"counts": counts, "next": "0"}
        self.assertEqual(contracts.cli_answer("s1", json.dumps(cli).encode()), [{"repo": "acme/pack", "skills": 2}])
        self.assertEqual(contracts.mcp_answer("s1", mcp), [{"repo": "acme/pack", "skills": 2}])
        with self.assertRaises(ValueError):
            contracts.cli_answer("s2", json.dumps(cli).encode())
        with self.assertRaises(ValueError):
            contracts.mcp_answer("s2", mcp)

if __name__ == "__main__":
    unittest.main()
