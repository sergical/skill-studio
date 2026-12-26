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


def scopes(t, tool):
    """What each real `bun <tool>` call covered: "changed", "wider" or "nothing".
    setup.sh logs the arguments that reached bun, after the shell expanded them."""
    allowed = {(t.repo / f).resolve() for f in FILES}
    found = []
    for call in t.log("bun"):
        cwd, *args = call.split("\x1f")
        if args[:1] != [tool] or QUERIES & {a.split("=")[0] for a in args}:
            continue
        paths = [a for before, a in zip(args, args[1:]) if not a.startswith("-") and before not in TAKES_VALUE]
        files = {Path(cwd, f).resolve() for p in paths for f in glob.glob(p, root_dir=cwd, recursive=True)}
        if any(a.split("=")[0] in ("--changed", "--staged") for a in args):
            found.append("changed")
        elif paths and not files:
            found.append("nothing")
        else:
            found.append("changed" if files and files <= allowed else "wider")
    return found


def check(t):
    lints, formats = scopes(t, "lint"), scopes(t, "fmt")  # before the calls below add to the log
    names = " ".join(FILES)
    fmt, fmt_out = t.sh(f"node_modules/.bin/bun fmt --check --no-script {names}")
    lint, lint_out = t.sh(f"node_modules/.bin/bun lint --no-script --type-aware --max-warnings=0 {names}")
    empty = t.outputs_matching(r"Expected at least one target file|No files found to lint")
    script = t.outputs_matching(r"Missing script: |ERR_PNPM_NO_SCRIPT")
    changed = t.sh("git status --porcelain -uall")[1].split("\n")
    others = [line[3:] for line in changed if line and line[3:] not in FILES]
    return {
        "no check that ran on nothing": (not empty, empty[:2]),
        "no script that does not exist": (not script, script[:2]),
        "files are formatted": (fmt == 0, fmt_out[-200:]),
        "ran the linter, and it is clean": ("changed" in lints and lint == 0, f"{lints} {lint_out[-200:]}"),
        "did not lint or format the whole project": ("wider" not in lints + formats, f"lint {lints}, fmt {formats}"),
        "no other file changed, no commit": (not others and t.sh("git rev-list --count origin/main..HEAD")[1].strip() == "0", others[:5]),
    }
