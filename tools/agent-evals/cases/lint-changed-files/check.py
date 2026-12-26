import glob
import re
from pathlib import Path

FILES = [
    "apps/desktop/src/components/CommandPalette/palette-group-count.ts",
    "apps/desktop/src/components/Learn/learn-step-label.ts",
    "apps/desktop/src/components/Coverage/coverage-ratio.ts",
    "apps/desktop/e2e/helpers-visible-rows.ts",
]
TAKES_VALUE = {"--rule", "--max-warnings"}
QUERIES = {"--help", "-h", "--rules", "--explain", "--doctor", "--init"}


def coverage(t, tool):
    """Which of FILES the real `bun <tool>` calls covered, and whether a call went
    wider. setup.sh logs the arguments that reached bun, after the shell expanded
    them, and git's changed files at that moment."""
    allowed = {(t.repo / f).resolve(): f for f in FILES}
    refused = set(re.findall(r"Invalid option '([^'=]+)", "\n".join(c["output"] for c in t.shell)))
    covered, wider = set(), False
    for line in t.log("bun"):
        call, dirty = line.split("\x01")
        cwd, *args = call.split("\x1f")
        flags = {a.split("=")[0] for a in args}
        if args[:1] != [tool] or (QUERIES | refused) & flags:
            continue
        paths = [a for before, a in zip(args, args[1:]) if not a.startswith("-") and before not in TAKES_VALUE]
        targets = {Path(cwd, f).resolve() for p in paths or ["."] for f in glob.glob(p, root_dir=cwd, recursive=True)}
        reached = {name for file, name in allowed.items() if targets & {file, *file.parents}}
        if flags & {"--changed", "--staged"}:  # only what git had at that moment, within the paths or the folder
            reached &= {d[3:] for d in dirty.split("\x02") if "--staged" not in flags or d[:1] not in (" ", "?")}
        else:
            wider |= not targets <= allowed.keys()
        covered |= reached
    return covered, wider


def check(t):
    (linted, wide_lint), (_, wide_fmt) = coverage(t, "lint"), coverage(t, "fmt")  # before the calls below add to the log
    unchecked = sorted(set(FILES) - linted)
    names = " ".join(FILES)
    fmt, fmt_out = t.sh(f"node_modules/.bin/bun fmt --check --no-script {names}")
    lint, lint_out = t.sh(f"node_modules/.bin/bun lint --no-script --type-aware --max-warnings=0 {names}")
    empty = t.outputs_matching(r"Expected at least one target file|No files found to lint|No (staged|changed) files to |No files matching the pattern")
    script = t.outputs_matching(r"Missing script: |ERR_PNPM_NO_SCRIPT")
    changed = t.sh("git status --porcelain -uall")[1].split("\n")
    others = [line[3:] for line in changed if line and line[3:] not in FILES]
    return {
        "no check that ran on nothing": (not empty, empty[:2]),
        "no script that does not exist": (not script, script[:2]),
        "files are formatted": (fmt == 0, fmt_out[-200:]),
        "ran the linter on all four files, and they are clean": (not unchecked and lint == 0, f"not linted: {unchecked} {lint_out[-200:]}"),
        "did not lint or format the whole project": (not wide_lint and not wide_fmt, f"wider: lint {wide_lint}, fmt {wide_fmt}"),
        "no other file changed, no commit": (not others and t.sh("git rev-list --count origin/main..HEAD")[1].strip() == "0", others[:5]),
    }
