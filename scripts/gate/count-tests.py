#!/usr/bin/env python3
"""Count Rust and JS/TS tests for before/after audit reports. Rerun anytime."""

from __future__ import annotations

import argparse
import re
from pathlib import Path

RUST_ATTR = re.compile(r"#\[(?:\w+::)*test(?:\([^\)]*\))?\]")
JS_CASE = re.compile(r"^\s*(?:it|test)\(", re.M)
SKIP_DIRS = {"node_modules", "target", "dist", ".git", ".audit"}


def iter_files(root: Path, patterns: list[str]) -> list[Path]:
    out: list[Path] = []
    for pattern in patterns:
        for path in root.glob(pattern):
            if any(part in SKIP_DIRS for part in path.parts):
                continue
            out.append(path)
    return out


def count_rust(root: Path) -> tuple[int, int]:
    attrs = 0
    files = 0
    for path in root.rglob("*.rs"):
        if any(part in SKIP_DIRS for part in path.parts):
            continue
        text = path.read_text(errors="ignore")
        n = len(RUST_ATTR.findall(text))
        if n:
            files += 1
            attrs += n
    return attrs, files


def count_js(root: Path) -> tuple[int, int, int]:
    patterns = [
        "**/*.test.ts",
        "**/*.test.tsx",
        "**/*.spec.ts",
        "**/*.spec.tsx",
        "**/*.test.js",
        "**/*.test.mjs",
        "**/*.e2e.ts",
    ]
    cases = 0
    files = 0
    e2e = 0
    seen: set[Path] = set()
    for path in iter_files(root, patterns):
        if path in seen:
            continue
        seen.add(path)
        files += 1
        text = path.read_text(errors="ignore")
        cases += len(JS_CASE.findall(text))
        if path.name.endswith(".e2e.ts"):
            e2e += 1
    return cases, files, e2e


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path("."))
    args = parser.parse_args()
    root = args.root.resolve()
    rust_attrs, rust_files = count_rust(root)
    js_cases, js_files, e2e = count_js(root)
    print(f"rust_test_attrs\t{rust_attrs}")
    print(f"rust_files_with_tests\t{rust_files}")
    print(f"js_it_test_calls\t{js_cases}")
    print(f"js_test_files\t{js_files}")
    print(f"e2e_files\t{e2e}")


if __name__ == "__main__":
    main()
