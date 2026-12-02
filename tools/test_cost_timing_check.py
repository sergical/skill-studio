"""Tests for tools/cost-timing-check.py: the timing gate fails a real slowdown,
passes runner noise, and its tune rule sets limits no past run fails."""

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "cost_timing_check", Path(__file__).with_name("cost-timing-check.py"))
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)

LIMITS = {"cli_mcp": {"ratio": 2.75, "floor_ms": 350}, "desktop": {"ratio": 2.0, "floor_ms": 100}}


def write_run(folder, flows=None, ui=None):
    """A run folder as the Cost workflow downloads it."""
    if flows is not None:
        (folder / "cost-flows").mkdir(parents=True)
        (folder / "cost-flows/flows.json").write_text(json.dumps(
            {"timings": {step: {"median_ms": ms} for step, ms in flows.items()}}))
    if ui is not None:
        (folder / "cost-ui").mkdir(parents=True)
        (folder / "cost-ui/ui.json").write_text(json.dumps(
            {"browsers": {"webkit": {"interactions": {
                name: {"ms": {"median": ms}} for name, ms in ui.items()}}}}))
    return folder


class TimingGate(unittest.TestCase):
    def test_a_step_four_times_slower_than_main_fails_and_noise_passes(self):
        main = [{("cli_mcp", "cli.remove"): ms, ("desktop", "webkit:app-open"): 500}
                for ms in (700, 760, 740)]
        slow = {("cli_mcp", "cli.remove"): 2_960, ("desktop", "webkit:app-open"): 520}
        failed = gate.failures(slow, gate.baseline(main), LIMITS)
        self.assertEqual([step for _, _, step, _, _ in failed], ["cli.remove"])
        # A fast step that triples stays under the absolute floor: runner noise, not a regression.
        noisy = {("cli_mcp", "mcp.split"): 60, ("desktop", "webkit:app-open"): 740}
        self.assertEqual(gate.failures(noisy, gate.baseline(
            [{("cli_mcp", "mcp.split"): 20, ("desktop", "webkit:app-open"): 500}]), LIMITS), [])

    def test_tuned_limits_fail_none_of_the_runs_they_were_tuned_on(self):
        runs = [{("cli_mcp", "cli.remove"): ms, ("desktop", "webkit:skills-open"): ui}
                for ms, ui in ((700, 220), (1_600, 230), (650, 300), (720, 210), (690, 225))]
        tuned = gate.tune(runs)
        for i, run in enumerate(runs):
            self.assertEqual(gate.failures(run, gate.baseline(runs[:i] + runs[i + 1:]), tuned), [])

    def test_check_reads_run_folders_and_exits_1_on_a_slowdown(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            mains = [write_run(tmp / f"main{i}", {"cli.remove": 740}, {"app-open": 500})
                     for i in range(3)]
            now = write_run(tmp / "now", {"cli.remove": 3_000}, {"app-open": 510})
            thresholds = tmp / "limits.json"
            thresholds.write_text(json.dumps({**LIMITS, "tuned": {"runs": 3}}))
            import subprocess
            import sys
            done = subprocess.run(
                [sys.executable, str(Path(__file__).with_name("cost-timing-check.py")), "check",
                 "--now", str(now), "--main", *map(str, mains), "--thresholds", str(thresholds)],
                capture_output=True, text=True)
            self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
            self.assertIn("cli.remove", done.stdout)


if __name__ == "__main__":
    unittest.main()
