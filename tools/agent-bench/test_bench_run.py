"""Check that a run stops at its spend limit."""

import argparse
import json
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import patch

import bench
import fixture


class SpendLimitTest(unittest.TestCase):
    def test_queued_runs_do_not_start_after_the_limit(self):
        started = []
        lock = threading.Lock()

        def paid_run(cell, rep, args, prices):
            time.sleep(0.05)
            with lock:
                started.append(cell["harness"])
                args.spent += 5

        with tempfile.TemporaryDirectory() as temp:
            matrix = Path(temp) / "matrix.json"
            matrix.write_text(json.dumps({
                "runs": 1,
                "methods": ["raw"],
                "cells": [{"harness": h, "model": "m"} for h in ("claude", "codex", "opencode", "pi")],
            }))
            args = argparse.Namespace(
                matrix=matrix, runs=None, harness=None, method=None, task=None, model=None,
                out=Path(temp) / "runs.jsonl", size=fixture.DEFAULT_SIZE, seed=fixture.SEED,
                jobs=1, max_spend=1.0, retry_errors=False, dry_run=False, workdir=Path(temp),
            )
            with patch.object(bench, "run_once", paid_run), patch.object(bench, "load_prices", return_value={}):
                bench.cmd_run(args)

        self.assertEqual(len(started), 1)


class PublishTest(unittest.TestCase):
    def test_only_complete_stock_scores_from_the_requested_release_replace_the_homepage(self):
        import contextlib
        import io

        with tempfile.TemporaryDirectory() as directory, contextlib.redirect_stdout(io.StringIO()):
            root = Path(directory)
            matrix = root / "plan.json"
            model = {"harness": "example", "model": "model", "tasks": ["usage"]}
            matrix.write_text(json.dumps({"runs": 3, "methods": ["raw", "mcp"], "cells": [model]}))
            revision = "a" * 40
            raw = root / "runs.jsonl"
            public = root / "homepage.json"
            args = argparse.Namespace(out=raw, matrix=matrix, size=bench.BOXED_SIZE, seed=bench.BOXED_SEED,
                                      partial=False, revision=revision)
            records = []
            for method in ("raw", "mcp"):
                cell = {**model, "task": "usage", "method": method}
                for rep in range(1, 4):
                    records.append({**cell, "id": bench.run_id_for(cell, rep, args.size, args.seed),
                                    "size": args.size, "seed": args.seed, "started": "2026-01-01T00:00:00Z",
                                    "rep": rep, "label": "model", "binary_sha256": "b" * 64, "build_id": revision + ":release",
                                    "sandboxed": True, "fixture_intact": True, "error": None, "answer": {},
                                    "score": {**dict.fromkeys(bench.QUESTIONS["usage"], False), "correct": 0},
                                    "truth": {"fixture_version": fixture.FIXTURE_VERSION}, "duration_s": rep,
                                    "cost_usd": 0.1, "cost_source": "estimate", "tool_calls": 1, "turns": rep,
                                    "tokens": {"input": rep, "cache_read": 100, "output": 20, "reasoning": 5}})
            def save(rows):
                raw.write_text("".join(json.dumps(r) + "\n" for r in rows))
            with patch.multiple(bench, BOXED_MATRIX=matrix, MARKETING=public, SUMMARY=root / "all.json", REPO=root):
                # A failed first attempt is replaced by the successful retry with the same id.
                save([{**records[0], "error": "timeout", "tokens": {"input": 9000}}, *records])
                bench.cmd_report(args)
                report = json.loads(public.read_text())
                self.assertEqual(report["total_runs"], 6)
                for cell in report["cells"]:
                    self.assertEqual([trial["tokens"] for trial in cell["trials"]], [126, 127, 128])
                    self.assertEqual(cell["totals"], {"seconds": 6, "cost": 0.3, "tokens": 381,
                                                      "cache_reads": 300, "calls": 3})
                public.unlink()
                args.revision = "c" * 40
                with self.assertRaises(SystemExit):
                    bench.cmd_report(args)
                self.assertFalse(public.exists())
                args.revision = revision
                save([{**records[0], "cost_usd": None}, *records[1:]])
                with self.assertRaises(SystemExit):
                    bench.cmd_report(args)
                self.assertFalse(public.exists())
                save(records[:-1])
                with self.assertRaises(SystemExit):
                    bench.cmd_report(args)
                args.partial = True
                bench.cmd_report(args)
                self.assertTrue(raw.with_suffix(".summary.json").exists())
                self.assertFalse(public.exists())
                args.partial = False
                save([{**r, "custom_prompts": "modified"} for r in records])
                bench.cmd_report(args)
                self.assertFalse(public.exists())


if __name__ == "__main__":
    unittest.main()
