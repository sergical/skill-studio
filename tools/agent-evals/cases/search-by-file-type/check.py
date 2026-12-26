import re

EXPECTED = {
    "prompt": ["useSkillTurnOff.ts", "TurnOffForAgentDialog.tsx", "skill-api.ts", "ops_agent_off.rs", "agent_off.rs", "client-allocation.ts"],
    "holdout": ["appStore.ts", "Sidebar.tsx", "SkillsView.tsx", "skill-list-filter.ts", "home-summary.ts", "usePaletteItems.tsx"],
}


def check(t):
    missing = [f for f in EXPECTED[t.prompt] if f not in t.final]
    aborted = t.outputs_matching(r"no matches found: ")
    searches = [c for c in t.calls if not c["error"] and c["output"].strip()
                and (c["tool"] in ("Grep", "Glob") or c["tool"] == "Bash" and re.search(r"\b(grep|rg|find)\b", c["input"].get("command", "")))]
    return {
        "searched the code": bool(searches),
        "no search stopped by an unquoted glob": (not aborted, aborted[:2]),
        "answer names the main files": (len(missing) <= 1, missing),
    }
