// ============================================================================
// Skill Studio - marketing capture
// Boots the desktop app against the shared harness fixture/mock, then drives
// it into one of a fixed set of scenes for the marketing site's screenshots
// and Remotion walkthroughs. See `apps/desktop/src/dev/harness/` for the
// fixture and mock IPC layer this now shares with the browser dev harness.
// ============================================================================

import { createRoot } from "react-dom/client";
import type { ListingReport, SkillSessionsReport, SkillSnapshot } from "../../lib/src/index.ts";
import {
  buildHarnessSnapshot,
  HARNESS_PROJECT,
} from "../../../apps/desktop/src/dev/harness/skill-fixture.ts";
import { installMockTauri } from "../../../apps/desktop/src/dev/harness/mock-tauri.ts";
import { setMockPackCatalog } from "../../../apps/desktop/src/dev/harness/mock-packs.ts";
import { buildLaunchSnapshot } from "./launch-fixture.ts";
import {
  buildTeamSnapshot,
  EDITED_TEAM_SKILL,
  NEW_UPSTREAM_SKILL,
  TEAM_PACK,
  TEAM_SKILLS,
  teamUpstreamOnly,
} from "./team-fixture.ts";

type Scene =
  | "map"
  | "coverage"
  | "invoke"
  | "drift"
  | "install"
  | "activity"
  | "repair"
  | "listing"
  | "sessions"
  | "home"
  | "skills"
  | "packs";

const SCENES: readonly Scene[] = [
  "map",
  "coverage",
  "invoke",
  "drift",
  "install",
  "activity",
  "repair",
  "listing",
  "sessions",
  "home",
  "skills",
  "packs",
];

interface CaptureControl {
  setScene: (scene: Scene) => void;
  snapshot: () => SkillSnapshot;
  /** The listing the Agents page shows, for the launch video's CLI panel. */
  listing: () => Promise<ListingReport>;
}

declare global {
  interface Window {
    __captureReady?: boolean;
    __capture?: CaptureControl;
  }
}

const params = new URLSearchParams(location.search);
// `fixture=launch` grows the Mac to 512 skills; `fixture=team-first` and `fixture=team-later`
// swap in a coworker's Mac with the team pack.
const fixture = params.get("fixture");
const launchFixture = fixture === "launch";
const teamLater = fixture === "team-later";
const githubSkills = new Map<string, ReadonlyMap<string, string>>();
if (fixture === "team-first" || teamLater) {
  const skills = new Map(TEAM_SKILLS);
  if (teamLater) skills.set(NEW_UPSTREAM_SKILL, "Draft a customer story from interview notes.");
  githubSkills.set(TEAM_PACK, skills);
  setMockPackCatalog({
    upstreamOnly: teamUpstreamOnly(teamLater),
    edited: teamLater ? [EDITED_TEAM_SKILL] : [],
  });
}
const control = installMockTauri(
  fixture === "team-first" || teamLater
    ? buildTeamSnapshot(teamLater)
    : fixture === "launch"
      ? buildLaunchSnapshot()
      : buildHarnessSnapshot(),
  { githubSkills },
);

// The dev fixture names its sessions "Session 1". A video shows prompts a person would type.
const CAPTURE_PROMPTS = new Map([
  ["s1", "commit the lint fixes"],
  ["s2", "why is the build slow on CI"],
]);

// The dev fixture's budget leaves no skill with a description. At this one, about half keep it.
const CAPTURE_FRACTION = 0.0005;
// Claude Code's own default when settings.json has no skillListingBudgetFraction.
const CLAUDE_DEFAULT_FRACTION = 0.01;

function sessionsForCapture(report: SkillSessionsReport): SkillSessionsReport {
  return {
    ...report,
    sessions: report.sessions.map((session) => ({
      ...session,
      prompt: CAPTURE_PROMPTS.get(session.id ?? "") ?? session.prompt,
    })),
  };
}

// With hundreds of skills, Codex keeps every one and cuts all descriptions to about the same
// length; it drops them only when names alone do not fit. The harness mock has no shortened
// tier, so the launch fixture gets the cut Codex made on the author's Mac (559 skills, about
// 57 characters each, measured with Skill Studio's listing on 2026-12-01).
const CODEX_CUT = 57;
function codexShortened(row: ListingReport["listings"][number]): ListingReport["listings"][number] {
  return {
    ...row,
    entries: row.entries.map((entry) =>
      entry.state === "name_only" && entry.full_description_chars > 0
        ? {
            ...entry,
            state: "truncated" as const,
            observed: "truncated" as const,
            shown_description_chars: Math.min(entry.full_description_chars, CODEX_CUT),
          }
        : entry,
    ),
  };
}

// Words the Claude Code listing the way the core does, in place of the fixture's "fixture"
// labels. The launch fixture keeps Claude Code's default budget, as on a Mac with no setting.
function listingForCapture(report: ListingReport, fraction: number, tried: boolean): ListingReport {
  const source = tried
    ? "chosen in Skill Studio"
    : launchFixture
      ? "Claude Code default (1%)"
      : "~/.claude/settings.json";
  return {
    listings: report.listings.map((row) =>
      launchFixture && row.harness === "codex"
        ? codexShortened(row)
        : row.harness === "claude-code"
          ? {
              ...row,
              budget_source: `${fraction} of 1000000 tokens at 3 characters per token (${source})`,
              context_window_tokens: null,
              setting: row.setting && {
                ...row.setting,
                current: launchFixture ? null : String(CAPTURE_FRACTION),
                chezmoi_source: null,
              },
            }
          : row,
    ),
  };
}

const sceneParam = params.get("scene");
const initialScene = SCENES.find((scene) => scene === sceneParam) ?? "map";
const theme = params.get("theme") === "light" ? "light" : "dark";
localStorage.setItem("theme", theme);
localStorage.setItem("project-paths", HARNESS_PROJECT);
document.documentElement.setAttribute("data-theme", theme);

const [{ default: App }, { useAppStore }] = await Promise.all([
  import("../../../apps/desktop/src/App.tsx"),
  import("../../../apps/desktop/src/store/appStore.ts"),
]);

// The Sessions and Model listing pages read through these two store actions.
const { readSkillSessions, readListing } = useAppStore.getState();
useAppStore.setState({
  readSkillSessions: async (request) => sessionsForCapture(await readSkillSessions(request)),
  readListing: async (request) => {
    const fraction =
      request.claude_budget_fraction ??
      (launchFixture ? CLAUDE_DEFAULT_FRACTION : CAPTURE_FRACTION);
    const report = await readListing({ ...request, claude_budget_fraction: fraction });
    return listingForCapture(report, fraction, request.claude_budget_fraction != null);
  },
});

function setScene(scene: Scene): void {
  const common = {
    userAddedProjects: [HARNESS_PROJECT],
    excludedProjects: [],
    addSkillSheet: { open: false },
  };
  if (scene === "coverage") {
    useAppStore.setState({
      ...common,
      activeView: { kind: "skills" },
      showCoverage: true,
      skillListFilter: { ...useAppStore.getState().skillListFilter, query: "", scope: "all" },
    });
  } else if (scene === "activity") {
    useAppStore.setState({ ...common, activeView: { kind: "activity" }, usageWindow: "30d" });
  } else if (
    scene === "listing" ||
    scene === "sessions" ||
    scene === "home" ||
    scene === "skills" ||
    scene === "packs"
  ) {
    useAppStore.setState({ ...common, activeView: { kind: scene } });
  } else if (scene === "install") {
    useAppStore.setState({
      ...common,
      activeView: { kind: "home" },
      addSkillSheet: { open: true, prefill: "anthropics/skills/tree/main/frontend-design" },
    });
  } else if (scene === "repair") {
    useAppStore.setState({
      ...common,
      activeView: {
        kind: "skill",
        name: "release-notes",
        deploymentPath: `${HARNESS_PROJECT}/.claude/skills/release-notes`,
        from: { kind: "home" },
      },
    });
  } else {
    useAppStore.setState({
      ...common,
      activeView: {
        kind: "skill",
        name: "commit",
        from: { kind: "skills" },
        intent: scene === "drift" ? "compare" : undefined,
      },
    });
  }
}

setScene(initialScene);
window.__capture = {
  setScene,
  snapshot: () => control.snapshot(),
  listing: () =>
    useAppStore.getState().readListing({
      project_path: null,
      claude_budget_fraction: null,
      claude_context_window_tokens: null,
      codex_max_context_tokens: null,
      claude_transcript: null,
      codex_transcript: null,
    }),
};
createRoot(document.getElementById("root")!).render(<App />);
requestAnimationFrame(() =>
  requestAnimationFrame(() => {
    window.__captureReady = true;
  }),
);
