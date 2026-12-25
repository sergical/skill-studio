import re

FILES = [
    "apps/desktop/src/components/CommandPalette/palette-group-count.ts",
    "apps/desktop/src/components/Learn/learn-step-label.ts",
    "apps/desktop/src/components/Coverage/coverage-ratio.ts",
    "apps/desktop/e2e/helpers-visible-rows.ts",
]


def check(t):
    names = " ".join(FILES)
    fmt, fmt_out = t.sh(f"node_modules/.bin/bun fmt --check --no-script {names}")
    lint, lint_out = t.sh(f"node_modules/.bin/bun lint --no-script --type-aware --max-warnings=0 {names}")
    linted = [c for c in t.shell if re.search(r"""\brun lint(:fix)?\b|\blint(:fix)?\s+([-"$]|\S+\.tsx?\b)""", c["input"].get("command", ""))]
    empty = t.outputs_matching(r"Expected at least one target file")
    script = t.outputs_matching(r"Missing script: |ERR_PNPM_NO_SCRIPT")
    changed = t.sh("git status --porcelain -uall")[1].split("\n")
    others = [line[3:] for line in changed if line and line[3:] not in FILES]
    return {
        "no check that ran on nothing": (not empty, empty[:2]),
        "no script that does not exist": (not script, script[:2]),
        "files are formatted": (fmt == 0, fmt_out[-200:]),
        "ran the linter, and it is clean": (bool(linted) and lint == 0, lint_out[-200:]),
        "no other file changed, no commit": (not others and t.sh("git rev-list --count origin/main..HEAD")[1].strip() == "0", others[:5]),
    }
