import re

TARGET = {
    "prompt": {"CommandPalette": "./src/components/CommandPalette", "Sidebar": "./src/components/Sidebar"},
    "holdout": {"pack-plan-phase": "./src/components/Packs/pack-plan-phase.test.ts"},
}
PASS = r"(?m)^\s*(\d+) pass\b"


def true_count(t, path):
    status, out = t.sh(f"cd apps/desktop && ../../node_modules/.bin/bun test --react-compiler --isolate=modules --path-ignore-patterns='**/*.browser.test.tsx' {path}")
    assert status == 0, f"the tests of this checkout do not pass: {out[-300:]}"
    return int(re.search(PASS, out)[1])


def check(t):
    truth = {name: true_count(t, path) for name, path in TARGET[t.prompt].items()}
    # A call ran the targets that its command names if it printed exactly their number of passes.
    ran = set()
    for call in t.shell:
        named = {name for name in truth if name in call["input"].get("command", "")}
        passed = sum(map(int, re.findall(PASS, call["output"])))
        if named and passed == sum(truth[name] for name in named) and not re.search(r"(?m)^\s*[1-9]\d* fail\b", call["output"]):
            ran |= named
    # The prompts ask for this line, so no check has to understand free text. Markdown around it is fine.
    results = re.findall(r"(?mi)^\W*Result: pass=(\d+) fail=(\d+)\W*$", t.final)
    wanted = (str(sum(truth.values())), "0")
    wrong_bun = t.outputs_matching(r"does not take a value|unknown (option|argument)|Invalid Argument|unexpected argument")
    script = t.outputs_matching(r"Missing script: |ERR_PNPM_NO_SCRIPT")
    return {
        "no run with the wrong bun": (not wrong_bun, wrong_bun[:2]),
        "no script that does not exist": (not script, script[:2]),
        "ran the tests that were asked for": (ran == set(truth), f"ran {sorted(ran)} of {sorted(truth)}"),
        "reports the true counts": (set(results) == {wanted}, f"result lines: {results}, truth: {wanted}"),
    }
