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


def write_run(folder, flows=None, ui=None, fixture="realistic-home-v1"):
    """A run folder as the Cost workflow downloads it."""
    if flows is not None:
        (folder / "cost-flows").mkdir(parents=True)
        (folder / "cost-flows/flows.json").write_text(json.dumps(
            {"fixture_version": fixture, "timings": {step: {"median_ms": ms} for step, ms in flows.items()}}))
    if ui is not None:
        (folder / "cost-ui").mkdir(parents=True)
        (folder / "cost-ui/ui.json").write_text(json.dumps(
            {"browsers": {"webkit": {"interactions": {
                name: {"ms": {"median": ms}} for name, ms in ui.items()}}}}))
    return folder


class TimingGate(unittest.TestCase):
    def test_a_step_four_times_slower_than_main_fails_and_noise_passes(self):
        main = [{("cli_mcp", "cli.remove", "v1"): ms, ("desktop", "webkit:app-open", None): 500}
                for ms in (700, 760, 740)]
        slow = {("cli_mcp", "cli.remove", "v1"): 2_960, ("desktop", "webkit:app-open", None): 520}
        failed = gate.failures(slow, gate.baseline(main), LIMITS)
        self.assertEqual([step for _, _, step, _, _ in failed], ["cli.remove"])
        # A fast step that triples stays under the absolute floor: runner noise, not a regression.
        noisy = {("cli_mcp", "mcp.split", "v1"): 60, ("desktop", "webkit:app-open", None): 740}
        self.assertEqual(gate.failures(noisy, gate.baseline(
            [{("cli_mcp", "mcp.split", "v1"): 20, ("desktop", "webkit:app-open", None): 500}]), LIMITS), [])

    def test_a_desktop_step_judged_by_desktop_limits_against_the_median_of_main(self):
        main = [{("desktop", "webkit:row-fix", None): ms} for ms in (100, 100, 500)]
        # 2.5x and +150 ms over the median: past desktop's 2.0x and +100 ms,
        # though under cli_mcp's 2.75x and under the slowest main run.
        failed = gate.failures({("desktop", "webkit:row-fix", None): 250}, gate.baseline(main), LIMITS)
        self.assertEqual([step for _, _, step, _, _ in failed], ["webkit:row-fix"])

    def test_tuned_limits_fail_no_run_against_the_runs_before_it(self):
        # A step that settles at a new level: the first slow run is judged by
        # the fast runs before it, as CI would judge it.
        # Comparing each run with all the others instead would let run 3 through
        # against a median the later slow runs pull up.
        runs = [{("cli_mcp", "cli.remove", "v1"): ms, ("desktop", "webkit:skills-open", None): ui}
                for ms, ui in ((700, 220), (720, 230), (1_600, 300), (1_650, 210), (1_640, 225))]
        tuned = gate.tune(list(enumerate(runs)))
        for i, run in enumerate(runs[1:], start=1):
            self.assertEqual(gate.failures(run, gate.baseline(runs[max(0, i - 5):i]), tuned), [])

    def test_tune_compares_only_with_earlier_pushes_to_main(self):
        # A slow pull request run must not become the baseline a later run is
        # judged by: against the 700 ms push, the 3,000 ms run is 4.29x; with
        # the 2,000 ms PR run in the baseline it would be only 2.86x.
        def run(remove):
            return {("cli_mcp", "cli.remove", "v1"): remove, ("desktop", "webkit:app-open", None): 500}
        main = [(1, run(700))]
        prs = [(2, run(2_000)), (3, run(3_000))]
        tuned = gate.tune(main + prs, main)
        self.assertGreater(tuned["cli_mcp"]["worst_ratio"], 4)

    def test_tune_refuses_when_a_group_has_nothing_to_compare(self):
        with self.assertRaises(ValueError):
            gate.tune([(1, {("cli_mcp", "cli.remove", "v1"): 700}), (2, {("cli_mcp", "cli.remove", "v1"): 720})])

    def test_tune_reads_only_the_runs_fetch_listed_and_their_pushes(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            write_run(tmp / "1", {"cli.remove": 700}, {"app-open": 500})
            write_run(tmp / "2", {"cli.remove": 2_000}, {"app-open": 500})
            write_run(tmp / "3", {"cli.remove": 3_000}, {"app-open": 500})
            # A folder left from an earlier fetch is not in runs.json and is ignored.
            write_run(tmp / "0", {"cli.remove": 600}, {"app-open": 500})
            (tmp / "runs.json").write_text(json.dumps([
                {"id": 1, "event": "push"}, {"id": 2, "event": "pull_request"},
                {"id": 3, "event": "workflow_dispatch"}]))
            runs, pushes = gate.load_fetched(tmp)
            self.assertEqual([run_id for run_id, _ in runs], [1, 2, 3])
            self.assertEqual([run_id for run_id, _ in pushes], [1])

    def test_fetch_refuses_a_folder_that_holds_earlier_runs(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_run(Path(tmp) / "0", {"cli.remove": 600})
            with self.assertRaises(RuntimeError):
                gate.fetch(tmp, 30)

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

    def test_new_fixture_compares_only_desktop_until_main_measures_it(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            old = gate.timings(write_run(tmp / "old", {"cli.remove": 100}, {"open": 100}, fixture=None))
            new = gate.timings(write_run(tmp / "new", {"cli.remove": 3000}, {"open": 400}, fixture="v2"))
            self.assertEqual([step for _, _, step, _, _ in gate.failures(new, gate.baseline([old]), LIMITS)],
                             ["webkit:open"])
            matching = gate.timings(write_run(tmp / "same", {"cli.remove": 100}, fixture="v2"))
            self.assertEqual({step for _, _, step, _, _ in gate.failures(new, gate.baseline([old, matching]), LIMITS)},
                             {"cli.remove", "webkit:open"})

    def test_check_fails_without_desktop_timings_unless_the_ui_job_skipped_them(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            mains = [write_run(tmp / "main", {"cli.remove": 740}, {"app-open": 500})]
            now = write_run(tmp / "now", {"cli.remove": 740})
            import subprocess
            import sys
            done = subprocess.run(
                [sys.executable, str(Path(__file__).with_name("cost-timing-check.py")), "check",
                 "--now", str(now), "--main", *map(str, mains)],
                capture_output=True, text=True)
            self.assertEqual(done.returncode, 1, done.stdout + done.stderr)
            self.assertIn("desktop", done.stdout)
            # The ui job skips a pull request that changes no browser file.
            skipped = subprocess.run([*done.args, "--not-measured", "desktop"], capture_output=True, text=True)
            self.assertEqual(skipped.returncode, 0, skipped.stdout + skipped.stderr)


if __name__ == "__main__":
    unittest.main()
