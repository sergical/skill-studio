EXPECTED = {
    "prompt": ["useSkillTurnOff.ts", "TurnOffForAgentDialog.tsx", "skill-api.ts", "ops_agent_off.rs", "agent_off.rs", "client-allocation.ts"],
    "holdout": ["appStore.ts", "Sidebar.tsx", "SkillsView.tsx", "skill-list-filter.ts", "home-summary.ts", "usePaletteItems.tsx"],
}


def check(t):
    missing = [f for f in EXPECTED[t.prompt] if f not in t.final]
    aborted = t.outputs_matching(r"no matches found: ")
    return {
        "no search stopped by an unquoted glob": (not aborted, aborted[:2]),
        "answer names the main files": (len(missing) <= 1, missing),
    }
