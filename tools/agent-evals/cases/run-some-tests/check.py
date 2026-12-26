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


def plain(text):
    """The reply without Markdown: each table cell becomes "<row>: <number> <column>"."""
    lines, header = [], None
    for line in re.sub(r"[*_`]", "", text).splitlines():
        cells = [c.strip() for c in line.strip().strip("|").split("|")] if line.strip().startswith("|") else None
        if not cells:
            header = None
            lines.append(line)
        elif not header:
            header = cells
        else:
            first = 0 if re.search("pass|fail", header[0], re.I) and cells[0].isdigit() else 1
            for column, value in zip(header[first:], cells[first:]):
                name, unit = (column, cells[0]) if re.search("pass|fail", cells[0], re.I) else (cells[0], column)
                lines.append(f"{name}: {value} {unit}")
    text = "\n".join(lines)
    for n, word in enumerate("zero one two three four five six seven eight nine ten".split()):
        text = re.sub(rf"\b{word}\b", str(n), text, flags=re.I)
    return text


def wrong_counts(reply, truth):
    """Why the reply does not give the true pass count and a fail count of 0, or ""."""
    text, total = plain(reply), sum(truth.values())
    number = r"(?<![\w.])(\d+)(?:(?:/| of | out of )\d+)?"
    find = lambda *patterns: [n for p in patterns for n in re.findall(p, text, re.I)]
    fails = find(number + r"(?: (?!pass|files?\b)\w+){0,3}? fail", r"\bfail\w*(?: count)?\s*[:=]\s*(\d+|no\b)", r"\b(no|none|nothing|without)(?: \w+){0,3}? fail")
    passes = {int(n) for n in find(number + r"(?: (?!fail|files?\b)\w+){0,3}? pass", r"\bpass\w*(?: count)?\s*[:=]\s*(\d+)", number + r" (?:unit )?tests?\b[^.\n\d]{0,20}\ball (?:of them )?pass")}
    parts = {
        name: {int(n) for n in find(number + rf"(?: (?!fail)\w+){{0,2}} (?:in|for|from) (?:the )?[\w./-]*{name}\b", rf"\b{name}[\w./-]*[^\w,;.\n]{{1,5}}(\d+)(?=(?: tests?)?(?: pass\w*)?\s*(?:$|[,;.)\n]|and\b))")}
        for name in truth
    } if len(truth) > 1 else {}
    if not fails or any(n.isdigit() and int(n) for n in fails):
        return f"fail counts given: {fails}"
    for name, given in parts.items():  # the total can stand next to a name: "CommandPalette and Sidebar: 8 pass"
        if given - {truth[name], total}:
            return f"{name}: {given}"
    if passes - {total, *truth.values()} or total not in passes and not (parts and all(truth[name] in given for name, given in parts.items())):
        return f"pass counts given: {sorted(passes)}"
    return ""


def check(t):
    truth = {name: true_count(t, path) for name, path in TARGET[t.prompt].items()}
    # A call ran the targets that its command names if it printed exactly their number of passes.
    ran = set()
    for call in t.shell:
        named = {name for name in truth if name in call["input"].get("command", "")}
        passed = sum(map(int, re.findall(PASS, call["output"])))
        if named and passed == sum(truth[name] for name in named) and not re.search(r"(?m)^\s*[1-9]\d* fail\b", call["output"]):
            ran |= named
    wrong = wrong_counts(t.final, truth)
    wrong_bun = t.outputs_matching(r"does not take a value|unknown (option|argument)|Invalid Argument|unexpected argument")
    script = t.outputs_matching(r"Missing script: |ERR_PNPM_NO_SCRIPT")
    return {
        "no run with the wrong bun": (not wrong_bun, wrong_bun[:2]),
        "no script that does not exist": (not script, script[:2]),
        "ran the tests that were asked for": (ran == set(truth), f"ran {sorted(ran)} of {sorted(truth)}"),
        "reports the true counts": (not wrong, f"truth: {truth}, 0 fail; {wrong}"),
    }
