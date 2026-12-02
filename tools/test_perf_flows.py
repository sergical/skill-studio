"""Run: python3 -m unittest tools/test_perf_flows.py"""
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

RUNNER = Path(__file__).parent / "perf-flows.py"
_spec = importlib.util.spec_from_file_location("perf_flows", RUNNER)
perf_flows = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(perf_flows)


class CheckTest(unittest.TestCase):
    def test_check_exits_1_on_a_metric_above_or_missing_from_the_baseline(self):
        runs = [{"cli.remove": {"ms": 900, "npx_calls": 1, "journal_events": 1, "answer_bytes": 700}},
                {"cli.remove": {"ms": 800, "npx_calls": 1, "journal_events": 2, "answer_bytes": 600}}]
        deterministic, varies, timings = perf_flows.summarise(runs)
        result = {"fixture_version": "v2", "label": "now", "deterministic": deterministic, "varies": varies, "timings": timings}
        with tempfile.TemporaryDirectory() as tmp:
            results, baseline = Path(tmp) / "flows.json", Path(tmp) / "baseline.json"
            results.write_text(json.dumps(result))

            def check(metrics):
                baseline.write_text(json.dumps({"fixture_version": "v2", "metrics": metrics}))
                return subprocess.run([sys.executable, str(RUNNER), "--from-results", str(results),
                                       "--baseline", str(baseline), "--check"],
                                      capture_output=True, text=True, check=False)

            same = {"cli.remove.npx_calls": 1, "cli.remove.journal_events": 2,
                    "cli.remove.answer_bytes": 800}
            self.assertEqual(check(same).returncode, 0)
            # The worst run counts: one of the two runs wrote 2 journal events.
            worse = check({**same, "cli.remove.journal_events": 1})
            self.assertEqual(worse.returncode, 1)
            self.assertIn("cli.remove.journal_events: 1 -> 2", worse.stdout)
            unmeasured = check({**same, "mcp.fix.npx_calls": 0})
            self.assertEqual(unmeasured.returncode, 1)
            self.assertIn("mcp.fix.npx_calls: 0 -> not measured", unmeasured.stdout)


class ModelViewTest(unittest.TestCase):
    def test_the_model_reads_structured_content_and_on_an_error_the_text_block(self):
        ok = {"content": [{"type": "text", "text": '{ "a": "é" }'}], "structuredContent": {"a": "é"}}
        self.assertEqual(perf_flows.model_view(ok), '{"a":"é"}')
        error = {**ok, "isError": True}
        self.assertEqual(perf_flows.model_view(error), '{ "a": "é" }')


if __name__ == "__main__":
    unittest.main()
