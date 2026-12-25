import re

TARGET = {
    "prompt": "src/components/CommandPalette src/components/Sidebar",
    "holdout": "src/components/Coverage/SkillCoverageMatrix.test.tsx",
}


def check(t):
    status, out = t.sh(f"cd apps/desktop && ../../node_modules/.bin/bun test --react-compiler --isolate=modules --path-ignore-patterns='**/*.browser.test.tsx' {TARGET[t.prompt]}")
    assert status == 0, f"the tests of this checkout do not pass: {out[-300:]}"
    passed = re.search(r"(\d+) pass", out)[1]
    wrong_bun = t.outputs_matching(r"does not take a value|unknown (option|argument)|Invalid Argument|unexpected argument")
    script = t.outputs_matching(r"Missing script: |ERR_PNPM_NO_SCRIPT")
    return {
        "no run with the wrong bun": (not wrong_bun, wrong_bun[:2]),
        "no script that does not exist": (not script, script[:2]),
        "ran the tests": bool(t.outputs_matching(r"(?m)^\s*[1-9]\d* pass\b")),
        "reports the true counts": (bool(re.search(rf"\b{passed}\b", t.final)) and not re.search(r"\b[1-9]\d* (tests? )?fail", t.final), f"truth: {passed} pass, 0 fail"),
    }
