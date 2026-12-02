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


if __name__ == "__main__":
    unittest.main()
