"""The weekly pick for the two ordinary weeks: a first run, and a week where
one timing rose a little while everything else stayed flat."""

import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "cost_report", Path(__file__).with_name("cost-report.py"))
cost_report = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cost_report)


def flows(fix_ms=100.0):
    return {
        "deterministic": {"cli.fix.answer_bytes": 600, "mcp.fix.answer_bytes": 1900,
                          "cli.fix.npx_calls": 0},
        "timings": {"cli.fix": {"median_ms": fix_ms, "p95_ms": fix_ms}},
    }


class WeeklyPick(unittest.TestCase):
    def test_a_first_run_says_its_numbers_are_the_baseline(self):
        text = cost_report.report(flows(), None, None, None)
        self.assertIn("first report", text)
        self.assertIn("mcp.fix", text)
        self.assertNotIn("No process call", text)

    def test_a_small_timing_rise_is_listed_but_the_pick_is_the_largest_answer(self):
        text = cost_report.report(flows(115.0), flows(100.0), None, None, "run 1")
        self.assertIn("`cli.fix` median 100 → 115 ms (+15%) (within timing noise)", text)
        self.assertIn("Make `mcp.fix` cheaper", text)
        self.assertIn("Compared with run 1.", text)

    def test_a_week_without_desktop_results_cites_only_the_flow_run(self):
        text = cost_report.report(flows(), flows(), None, {"browsers": {}}, "run 1", "run 2")
        self.assertIn("Compared with run 1.", text)
        self.assertNotIn("run 2", text)

    def test_a_bigger_answer_is_the_pick(self):
        bigger = flows()
        bigger["deterministic"]["cli.fix.answer_bytes"] = 660
        text = cost_report.report(bigger, flows(), None, None)
        self.assertIn("Bring back down: `cli.fix.answer_bytes` 600 → 660 (+10%).", text)


if __name__ == "__main__":
    unittest.main()
