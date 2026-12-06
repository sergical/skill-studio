#!/usr/bin/env python3
"""Remove named Rust #[test]/#[tokio::test] functions from a file. Rerunnable."""

from __future__ import annotations

import argparse
import re
from pathlib import Path

FN_RE = re.compile(r"^(\s*)(?:pub\s+)?(?:async\s+)?fn\s+([A-Za-z0-9_]+)\s*\(")


def strip_tests(source: str, names: set[str]) -> tuple[str, list[str]]:
    lines = source.splitlines(keepends=True)
    out: list[str] = []
    removed: list[str] = []
    i = 0
    while i < len(lines):
        line = lines[i]
        # Collect attribute block ending at this fn
        if "fn " in line:
            m = FN_RE.match(line)
            if m and m.group(2) in names:
                name = m.group(2)
                # Walk back over blank lines and attributes belonging to this fn
                start = len(out)
                while start > 0 and out[start - 1].strip() == "":
                    start -= 1
                while start > 0 and out[start - 1].lstrip().startswith("#["):
                    start -= 1
                # Also drop a preceding doc comment block
                while start > 0 and (
                    out[start - 1].lstrip().startswith("///")
                    or out[start - 1].lstrip().startswith("//!")
                    or out[start - 1].strip() == ""
                ):
                    # stop at //! module docs that are not immediately above attrs
                    if out[start - 1].lstrip().startswith("//!"):
                        break
                    start -= 1
                    if start > 0 and out[start - 1].lstrip().startswith("///"):
                        continue
                    if start >= 0 and (start == 0 or not out[start - 1].lstrip().startswith("///")):
                        # trim trailing blank we may have included from above keep
                        while start < len(out) and out[start].strip() == "" and start > 0:
                            # only blanks between previous item and attrs
                            break
                        break
                del out[start:]
                # Skip the function body by brace count
                depth = 0
                seen_brace = False
                while i < len(lines):
                    for ch in lines[i]:
                        if ch == "{":
                            depth += 1
                            seen_brace = True
                        elif ch == "}":
                            depth -= 1
                    i += 1
                    if seen_brace and depth <= 0:
                        break
                removed.append(name)
                # Drop one following blank line if present
                if i < len(lines) and lines[i].strip() == "":
                    i += 1
                continue
        out.append(line)
        i += 1
    text = "".join(out)
    # Collapse 3+ blank lines
    text = re.sub(r"\n{3,}", "\n\n", text)
    return text, removed


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file", type=Path)
    parser.add_argument("names", nargs="+", help="test function names to remove")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    source = args.file.read_text()
    new, removed = strip_tests(source, set(args.names))
    missing = sorted(set(args.names) - set(removed))
    print(f"removed\t{len(removed)}")
    for name in removed:
        print(f"ok\t{name}")
    for name in missing:
        print(f"missing\t{name}")
    if not args.dry_run and removed:
        args.file.write_text(new)


if __name__ == "__main__":
    main()
