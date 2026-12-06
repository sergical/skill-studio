// ============================================================================
// Skill Studio - appStore tests
// Multi-select actions used by SkillListTable's "Create pack" flow.
// ============================================================================

import { beforeEach, describe, expect, it } from "vitest";
import { useAppStore } from "./appStore";

beforeEach(() => {
  useAppStore.setState({
    selectedSkillPaths: new Set(),
    activeView: { kind: "home" },
    skillListFilter: { scope: "all", query: "" },
  });
});

describe("skill selection", () => {
  it("setActiveView clears the selection so it doesn't leak across views", () => {
    useAppStore.getState().selectSkills(["/a", "/b"]);
    useAppStore.getState().setActiveView({ kind: "skills" });
    expect(useAppStore.getState().selectedSkillPaths).toEqual(new Set());
  });
});

describe("selection mode", () => {});

describe("skillListFilter", () => {
  beforeEach(() => {
    useAppStore.setState({
      skillListFilter: { scope: "all", query: "" },
      activeView: { kind: "home" },
    });
  });

  it("switching to Skills, then opening and closing a skill, leaves the filter unchanged", () => {
    useAppStore.getState().setSkillListFilter({ scope: "global", query: "regression" });
    useAppStore.getState().setActiveView({ kind: "skills" });
    useAppStore.getState().openSkill("find-bugs");
    useAppStore.getState().closeSkill();
    expect(useAppStore.getState().skillListFilter.scope).toBe("global");
    expect(useAppStore.getState().skillListFilter.query).toBe("regression");
  });

  it("changing scope clears the selection", () => {
    useAppStore.setState({
      skillListFilter: { scope: "global", query: "find" },
      selectedSkillPaths: new Set(["/global/find-bugs"]),
    });

    useAppStore.getState().setSkillListFilter({ scope: { project: "/repo" } });

    const state = useAppStore.getState();
    expect(state.skillListFilter).toEqual({ scope: { project: "/repo" }, query: "find" });
    expect(state.selectedSkillPaths).toEqual(new Set());
  });

  it("keeps selection for query and other unrelated filter changes", () => {
    useAppStore.setState({
      skillListFilter: { scope: "global", query: "" },
      selectedSkillPaths: new Set(["/global/find-bugs"]),
    });

    useAppStore.getState().setSkillListFilter({ query: "find", source: "manual" });

    const state = useAppStore.getState();
    expect(state.skillListFilter).toEqual({ scope: "global", query: "find", source: "manual" });
    expect(state.selectedSkillPaths).toEqual(new Set(["/global/find-bugs"]));
  });

  it("a Home navigation replaces the whole filter, so an earlier update filter does not survive a usage one", () => {
    useAppStore.getState().replaceSkillListFilter({ attention: "update" });
    useAppStore.getState().replaceSkillListFilter({ usage: "unused-30d" });

    const filter = useAppStore.getState().skillListFilter;
    expect(filter.usage).toBe("unused-30d");
    expect(filter.attention).toBeUndefined();
  });

  it("resetting a scoped filter also clears its stale selection", () => {
    useAppStore.setState({
      skillListFilter: { scope: "parked", query: "" },
      selectedSkillPaths: new Set(["/parked/find-bugs"]),
    });

    useAppStore.getState().resetSkillListFilter();

    expect(useAppStore.getState().skillListFilter).toEqual({ scope: "all", query: "" });
    expect(useAppStore.getState().selectedSkillPaths).toEqual(new Set());
  });
});

describe("compare intent", () => {
  it("openSkill with a compare intent stores it on the skill view", () => {
    useAppStore.getState().openSkill("find-bugs", undefined, "compare");
    const view = useAppStore.getState().activeView;
    expect(view.kind).toBe("skill");
    expect(view.kind === "skill" && view.intent).toBe("compare");
  });

  it("clearSkillIntent removes the intent without changing the rest of the view", () => {
    useAppStore.getState().openSkill("find-bugs", "/home/.agents/skills/find-bugs", "compare");
    useAppStore.getState().clearSkillIntent();
    const view = useAppStore.getState().activeView;
    expect(view.kind).toBe("skill");
    expect(view.kind === "skill" && view.intent).toBeUndefined();
    expect(view.kind === "skill" && view.deploymentPath).toBe("/home/.agents/skills/find-bugs");
  });

  it("clearSkillIntent is a no-op off the skill view", () => {
    useAppStore.getState().setActiveView({ kind: "home" });
    useAppStore.getState().clearSkillIntent();
    expect(useAppStore.getState().activeView).toEqual({ kind: "home" });
  });
});

describe("back/forward history", () => {
  const history = () => useAppStore.getState().navHistory;
  const skillView = (name: string, deploymentPath?: string) => ({
    kind: "skill" as const,
    name,
    deploymentPath,
    from: { kind: "home" as const },
  });

  beforeEach(() => {
    useAppStore.setState({
      activeView: { kind: "home" },
      navHistory: { back: [], forward: [] },
      knownSkillNames: null,
      defaultDeploymentPaths: null,
      pinnedDeployment: { skillName: undefined, path: undefined },
      leaveGuard: null,
      lastClosedSkillName: null,
    });
  });
  it("clearSkillIntent adds no entry, because the intent only describes how the page opened", () => {
    useAppStore.getState().openSkill("a", undefined, "compare");
    const before = history().back.length;
    useAppStore.getState().clearSkillIntent();
    expect(history().back).toHaveLength(before);
  });
  it("a leave guard defers the step; Cancel leaves state unchanged and confirm runs the step", () => {
    useAppStore.getState().setActiveView({ kind: "skills" });
    let proceed: (() => void) | null = null;
    useAppStore.setState({
      leaveGuard: (run) => {
        proceed = run;
        return true;
      },
    });
    const before = useAppStore.getState();
    useAppStore.getState().goBack();
    expect(useAppStore.getState().activeView).toBe(before.activeView);
    expect(useAppStore.getState().navHistory).toBe(before.navHistory);

    // The user confirms: the step is recomputed from the state at that moment.
    proceed!();
    expect(useAppStore.getState().activeView).toEqual({ kind: "home" });
    expect(history().forward.map((view) => view.kind)).toEqual(["skills"]);
  });

  it("counts every skill entry as present while knownSkillNames is null, so Back works before a snapshot loads", () => {
    useAppStore.getState().openSkill("gone");
    useAppStore.getState().setActiveView({ kind: "settings" });
    useAppStore.getState().goBack();
    expect(useAppStore.getState().activeView).toMatchObject({ kind: "skill", name: "gone" });
  });

  it("skips an entry for a skill missing from the snapshot once names are known", () => {
    useAppStore.getState().openSkill("gone");
    useAppStore.getState().setActiveView({ kind: "settings" });
    useAppStore.getState().setKnownSkillNames(new Set(["other"]));
    useAppStore.getState().goBack();
    expect(useAppStore.getState().activeView).toEqual({ kind: "home" });
  });

  it("opening the default copy's page again records no duplicate entry, so Back never lands on the same SKILL.md", () => {
    useAppStore.getState().setKnownSkillNames(new Set(["a"]), new Map([["a", "/d1"]]));
    useAppStore.getState().setActiveView(skillView("a", "/d1"));
    const before = history().back.length;
    useAppStore.getState().openSkill("a");
    expect(history().back).toHaveLength(before);
  });

  it("an explicit copy that is the new snapshot default but not the pinned copy still records an entry, and Back returns to the pinned page", () => {
    useAppStore.getState().setKnownSkillNames(new Set(["a"]), new Map([["a", "/d"]]));
    useAppStore.getState().openSkill("a");
    useAppStore.getState().setPinnedDeployment({ skillName: "a", path: "/x" });
    const before = history().back.length;
    useAppStore.getState().openSkill("a", "/d");
    expect(history().back).toHaveLength(before + 1);
    useAppStore.getState().goBack();
    expect(useAppStore.getState().activeView).toMatchObject({ kind: "skill", name: "a" });
    expect(useAppStore.getState().activeView).toHaveProperty("deploymentPath", "/x");
  });

  it("Back from a skill page to a list sets lastClosedSkillName, so the list restores its row cursor", () => {
    useAppStore.getState().setActiveView({ kind: "skills" });
    useAppStore.getState().openSkill("a");
    useAppStore.getState().goBack();
    expect(useAppStore.getState().activeView.kind).toBe("skills");
    expect(useAppStore.getState().lastClosedSkillName).toBe("a");
  });
});

describe("holdSkills", () => {
  it("holds only the free rows and leaves a row another act runs on; fails if two acts run on one row", () => {
    // Flow: an Update runs on "busy"; a bar action then asks for "busy" and "free". Expect: the
    // guard hands back only "free", holds it, and leaves "busy" running under its own act.
    useAppStore.setState({
      rowActs: new Map([
        ["busy", null],
        ["done", "Updated"],
      ]),
    });
    const held = useAppStore.getState().holdSkills(["busy", "free", "done"]);
    expect(held).toEqual(["free", "done"]);
    expect([...useAppStore.getState().rowActs]).toEqual([
      ["busy", null],
      ["done", null],
      ["free", null],
    ]);
  });
});
