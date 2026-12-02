"""Run: python3 -m unittest tools/test_perf_flows.py"""
import importlib.util
from pathlib import Path
import unittest

_spec = importlib.util.spec_from_file_location("perf_flows", Path(__file__).parent / "perf-flows.py")
perf_flows = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(perf_flows)


class CheckTest(unittest.TestCase):
    def test_check_fails_only_on_a_metric_above_its_baseline_and_uses_the_worst_run(self):
        runs = [{"cli.remove": {"ms": 900, "npx_calls": 1, "journal_events": 1, "answer_bytes": 700}},
                {"cli.remove": {"ms": 800, "npx_calls": 1, "journal_events": 2, "answer_bytes": 600}}]
        current, varies, _ = perf_flows.summarise(runs)
        self.assertEqual(varies, {"cli.remove.journal_events": [1, 2],
                                  "cli.remove.answer_bytes": [600, 700]})
        baseline = {"cli.remove.npx_calls": 1, "cli.remove.journal_events": 1,
                    "cli.remove.answer_bytes": 800}
        self.assertEqual(perf_flows.regressions(baseline, current),
                         [("cli.remove.journal_events", 1, 2)])
        self.assertEqual(perf_flows.regressions({}, current), [])


if __name__ == "__main__":
    unittest.main()
