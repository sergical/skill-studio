"""The weekly pick for the ordinary weeks: a first run, a week where one
timing rose a little while everything else stayed flat, and the pick of what
the model reads (model bytes, connect bytes) over the whole response."""

import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "cost_report", Path(__file__).with_name("cost-report.py"))
cost_report = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cost_report)


def flows(fix_ms=100.0):
    return {
        "fixture_version": "v2",
        "machine": "Linux x86_64",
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

    def test_a_run_on_another_platform_compares_answer_sizes_but_not_time(self):
        later = flows(3000)
        later["machine"] = "Darwin arm64"
        later["deterministic"]["cli.fix.answer_bytes"] = 660
        report = cost_report.report(later, flows(), None, None)
        self.assertIn("cli.fix.answer_bytes", report)
        self.assertNotIn("100 → 3,000 ms", report)
        self.assertIn("machine descriptions differ", report)

    def test_kernel_updates_keep_the_weekly_timing_comparison(self):
        previous, current = flows(100), flows(200)
        previous["machine"], current["machine"] = "Linux 6.1 x86_64", "Linux 6.2 x86_64"
        self.assertIn("100 → 200 ms", cost_report.report(current, previous, None, None))

    def test_a_fixture_change_cannot_be_picked_as_a_regression(self):
        current = flows()
        current["deterministic"]["mcp.fix.answer_bytes"] = 16131
        for previous_version in (None, "v1"):
            before = dict(flows(), fixture_version=previous_version)
            report = cost_report.report(current, before, None, None)
            self.assertIn("fixture versions", report)
            self.assertNotIn("+749%", report)
            self.assertNotIn("Bring back down", report)

    def test_a_bigger_answer_is_the_pick(self):
        bigger = flows()
        bigger["deterministic"]["cli.fix.answer_bytes"] = 660
        text = cost_report.report(bigger, flows(), None, None)
        self.assertIn("Bring back down: `cli.fix.answer_bytes` 600 → 660 (+10%).", text)

    def test_the_pick_is_the_answer_the_model_reads_most_of_not_the_biggest_response(self):
        now = flows()
        now["deterministic"] |= {"mcp.fix.model_bytes": 900, "mcp.library.answer_bytes": 1800,
                                 "mcp.library.model_bytes": 1000}
        text = cost_report.report(now, None, None, None)
        self.assertIn("Make `mcp.library` cheaper: the model reads 1,000 bytes", text)

    def test_a_rise_in_the_whole_response_alone_is_listed_but_not_the_pick(self):
        before = flows()
        before["deterministic"] |= {"mcp.fix.model_bytes": 900}
        now = flows()
        now["deterministic"] |= {"mcp.fix.model_bytes": 900, "mcp.fix.answer_bytes": 2100}
        text = cost_report.report(now, before, None, None)
        self.assertIn("`mcp.fix.answer_bytes` 1,900 → 2,100", text)
        self.assertNotIn("Bring back down", text)

    def test_tool_definitions_bigger_than_every_answer_are_the_pick(self):
        now = flows()
        now["deterministic"] |= {"mcp.connect.tools": 39, "mcp.connect.tools_list_bytes": 65000,
                                 "mcp.connect.instructions_bytes": 800}
        text = cost_report.report(now, None, None, None)
        self.assertIn("Make connecting cheaper: the 39 tool definitions and the instructions are "
                      "65,800 bytes", text)


if __name__ == "__main__":
    unittest.main()
