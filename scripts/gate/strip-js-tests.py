#!/usr/bin/env python3
"""Remove named it()/test() cases from a Vitest/Playwright file by title string."""

from __future__ import annotations

import argparse
import re
from pathlib import Path

# Matches it("..."), test('...'), it(`...`) at line start (with optional .only/.skip already gone)
CASE = re.compile(
    r"""^(\s*)(?:it|test)\(\s*(['"`])(?P<title>(?:\\.|(?!\2).)*)\2"""
)


def strip_cases(source: str, titles: set[str]) -> tuple[str, list[str]]:
    lines = source.splitlines(keepends=True)
    out: list[str] = []
    removed: list[str] = []
    i = 0
    while i < len(lines):
        m = CASE.match(lines[i])
        if m:
            # Unescape common sequences for match against TSV titles
            raw = m.group("title")
            title = bytes(raw, "utf-8").decode("unicode_escape") if "\\" in raw else raw
            # Also try raw as-is
            candidates = {raw, title}
            if candidates & titles:
                match_title = next(iter(candidates & titles))
                # Drop preceding blank / comment lines that are only for this test
                start = len(out)
                while start > 0 and out[start - 1].strip() == "":
                    start -= 1
                while start > 0 and out[start - 1].lstrip().startswith("//"):
                    start -= 1
                del out[start:]
                # Skip until this call's closing ); at depth 0 after the opening (
                depth_paren = 0
                depth_brace = 0
                started = False
                while i < len(lines):
                    line = lines[i]
                    for ch in line:
                        if ch == "(":
                            depth_paren += 1
                            started = True
                        elif ch == ")":
                            depth_paren -= 1
                        elif ch == "{":
                            depth_brace += 1
                        elif ch == "}":
                            depth_brace -= 1
                    i += 1
                    if started and depth_paren <= 0 and depth_brace <= 0:
                        # consume optional trailing semicolon already in line
                        break
                removed.append(match_title)
                if i < len(lines) and lines[i].strip() == "":
                    i += 1
                continue
        out.append(lines[i])
        i += 1
    text = "".join(out)
    text = re.sub(r"\n{3,}", "\n\n", text)
    return text, removed


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file", type=Path)
    parser.add_argument("titles", nargs="+")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    source = args.file.read_text()
    new, removed = strip_cases(source, set(args.titles))
    missing = sorted(set(args.titles) - set(removed))
    print(f"removed\t{len(removed)}")
    for t in removed:
        print(f"ok\t{t}")
    for t in missing:
        print(f"missing\t{t}")
    if not args.dry_run and removed:
        args.file.write_text(new)


if __name__ == "__main__":
    main()
