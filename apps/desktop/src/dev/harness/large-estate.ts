// ============================================================================
// Skill Studio - Dev Harness Large Estate
// The data behind the `five-agents-450` persona: 450 skills that five agents
// read, 90 projects, hundreds of agent sessions a day in worktrees of the same
// few repositories, a long history, and an update check that did not finish.
// Every name is made up. The counts are fixed by index, so Home, Skills and
// this file can be compared: 4 broken, 83 warnings, 45 updates (14 of them also
// have a warning), 67 skills with more than one copy, 272 unused.
// ============================================================================

import type {
  AgentSessions,
  BackgroundStatus,
  Deployment,
  InstalledSkill,
  SessionActionReport,
  SessionSummary,
  SkillCompare,
  SkillEvent,
  SkillSessionRollup,
  SkillSessionsReport,
  SkillSnapshot,
} from "@skill-studio/lib";
import { buildHarnessSnapshot, deployment, HARNESS_HOME, skill } from "./skill-fixture";

const HOUR_MS = 3_600_000;
const DAY_MS = 24 * HOUR_MS;

const SKILLS = 450;
const USED = 178;
const BROKEN = 4;
/** Skills in the order the builder lays them out: broken, then each kind of warning. */
const COPIES_DIFFER = 50;
const HEADER_WARNINGS = 18;
const HOME_PATHS = 9;
const MISSING_SKILLS = 6;
const WARNINGS = COPIES_DIFFER + HEADER_WARNINGS + HOME_PATHS + MISSING_SKILLS;
const UPDATES = 45;
const UPDATES_WITH_WARNING = 14;
/** Hand-written skills and forks have no update, and two of them are in the overlap. */
const NO_UPDATE_IN_OVERLAP = 2;
/** Skills with a second copy that matches the first. */
const SAME_COPIES = 17;

const AREAS = [
  "react",
  "postgres",
  "release",
  "design-system",
  "billing",
  "incident",
  "terraform",
  "accessibility",
  "webhook",
  "observability",
  "onboarding",
  "search-index",
  "email-template",
  "mobile-navigation",
  "feature-flag",
  "data-export",
  "auth-session",
  "payment-provider",
  "content-model",
  "queue-worker",
  "graphql",
  "motion",
  "typography",
  "video-caption",
  "pull-request",
  "changelog",
  "security-review",
  "browser-test",
  "localization",
  "performance-budget",
];
const JOBS = [
  "audit",
  "review",
  "setup",
  "migration",
  "debugging",
  "best-practices",
  "checklist",
  "writer",
  "planner",
  "generator",
  "triage",
  "cleanup",
  "reference",
  "workflow-for-monorepos",
  "explainer",
];
/** No GitHub account has these names. */
const SOURCES = [
  "northwind-sample/agent-skills",
  "harborline-sample/skills",
  "lumen-labs-sample/engineering-skills",
  "papertrail-sample/design-skills",
  "oakfield-sample/frontend-skills",
  "tidewater-sample/platform-skills",
  "brightside-sample/writing-skills",
  "quarry-sample/security-skills",
  "fieldnote-sample/video-skills",
  "juniper-sample/mobile-skills",
  "cinder-sample/data-skills",
  "meadow-sample/release-skills",
];
const DESCRIPTIONS = [
  (area: string, job: string) => `Use when you work on ${area}: ${job} steps, in order.`,
  (area: string, job: string) =>
    `Runs the ${job} for ${area} changes. Use before you open a pull request, after a review asks for changes, or when a build fails and the reason is not clear from the log.`,
  (area: string, job: string) =>
    `${area} ${job}. Covers the common mistakes, the checks to run and what to report back. Use it for new work and for a change to code that exists.`,
];

const REPOSITORIES = ["storefront", "ledger-service", "ui-kit"];
const WORKTREES = Array.from(
  { length: 40 },
  (_, index) =>
    `${HARNESS_HOME}/.t3/worktrees/${REPOSITORIES[index % 10 < 7 ? 0 : index % 10 < 9 ? 1 : 2]}/t3-${hex(index, 8)}-${hex(index + 91, 4)}-4${hex(index + 7, 3)}-${hex(index + 31, 4)}-${hex(index + 53, 12)}`,
);
/** A worktree counts as its repository, as the app's backend says. */
const repoOf = (worktree: string) => `${HARNESS_HOME}/src/${worktree.split("/").slice(-2)[0]}`;
const PROJECTS = [
  ...REPOSITORIES.map((name) => `${HARNESS_HOME}/src/${name}`),
  ...Array.from(
    { length: 87 },
    (_, index) =>
      `${HARNESS_HOME}/src/${AREAS[index % AREAS.length]}-${["app", "api", "lab"][Math.floor(index / AREAS.length)]}`,
  ),
];

/** `length` hex characters that look random and never change for the same `seed`. */
function hex(seed: number, length: number): string {
  let value = (seed + 1) * 2_654_435_761;
  let text = "";
  while (text.length < length) {
    value = (value * 48_271 + 11) % 2_147_483_647;
    text += value.toString(16).padStart(8, "0").slice(1, 7);
  }
  return text.slice(0, length);
}

const iso = (ms: number) => new Date(ms).toISOString();

/** `index` mixed, so neighbours by name do not share a state. 450 = 2·3²·5², so 173 visits all. */
const nameAt = (index: number) => {
  const mixed = (index * 173) % SKILLS;
  return {
    area: AREAS[mixed % AREAS.length],
    job: JOBS[Math.floor(mixed / AREAS.length)],
    name: `${AREAS[mixed % AREAS.length]}-${JOBS[Math.floor(mixed / AREAS.length)]}`,
  };
};

function largeSkill(index: number, now: number): InstalledSkill {
  const { area, job, name } = nameAt(index);
  const broken = index < BROKEN;
  const warning = index - BROKEN;
  const differs = warning >= 0 && warning < COPIES_DIFFER;
  const header = warning >= COPIES_DIFFER && warning < COPIES_DIFFER + HEADER_WARNINGS;
  const homePath = !header && warning >= COPIES_DIFFER && warning < WARNINGS - MISSING_SKILLS;
  const missingSkill = warning >= WARNINGS - MISSING_SKILLS && warning < WARNINGS;
  const sameCopies = index >= 100 && index < 100 + SAME_COPIES;
  const handWritten = index % 19 === 0;
  const fork = index % 37 === 5;
  const ownerKind = handWritten || fork ? "manual" : index % 3 === 0 ? "skills-sh" : "dotagents";
  const project = PROJECTS[(index * 7) % PROJECTS.length];
  // A copy of a repository's skill sits in a worktree of it.
  const worktree = WORKTREES.find((folder) => repoOf(folder) === project);
  const hash = `h${index}`;
  const copy = (input: Partial<Deployment> & Pick<Deployment, "agent" | "scope" | "path">) =>
    deployment({ content_hash: hash, owner_kind: ownerKind, ...input });
  const shared = `${HARNESS_HOME}/.agents/skills/${name}`;
  const deployments = broken
    ? [
        copy({
          agent: "shared",
          scope: "project",
          project_path: project,
          path: `${project}/.agents/skills/${name}`,
          spec_violations: ["missing required frontmatter field: description"],
        }),
      ]
    : index >= SKILLS - 6
      ? [
          copy({
            agent: "Claude Code",
            scope: "global",
            path: `${HARNESS_HOME}/.claude/skills/${name}`,
            owner_kind: "manual",
          }),
        ]
      : [
          copy({
            agent: "shared",
            scope: "global",
            path: shared,
            spec_violations: header
              ? [
                  index % 2 === 0
                    ? "missing required frontmatter field: name"
                    : `name "${area}" does not match its directory name "${name}"`,
                ]
              : [],
          }),
          copy({
            agent: "Claude Code",
            scope: "global",
            path: `${HARNESS_HOME}/.claude/skills/${name}`,
            is_symlink: true,
            symlink_target: shared,
            resolved_path: shared,
          }),
          ...(differs || sameCopies
            ? [
                copy({
                  agent: index % 4 === 0 ? "Codex" : "shared",
                  scope: index % 4 === 0 ? "global" : "project",
                  project_path: index % 4 === 0 ? undefined : (worktree ?? project),
                  project_repo: index % 4 === 0 || !worktree ? undefined : project,
                  path:
                    index % 4 === 0
                      ? `${HARNESS_HOME}/.codex/skills/${name}`
                      : `${worktree ?? project}/.agents/skills/${name}`,
                  owner_kind: index % 4 === 0 ? "manual" : ownerKind,
                  content_hash: differs ? `${hash}-other` : hash,
                }),
              ]
            : []),
        ];
  const source = handWritten ? "manual" : SOURCES[index % SOURCES.length];
  const problem = homePath ? "home_path" : missingSkill ? "needs_missing_skill" : null;
  const installed = now - (4 + ((index * 13) % 210)) * DAY_MS;
  const built = skill({
    name,
    source,
    source_url: handWritten ? null : `https://github.com/${source}`,
    source_type: handWritten ? "local" : "github",
    source_kind: handWritten
      ? "manual"
      : fork
        ? "fork"
        : ownerKind === "skills-sh"
          ? "skills-sh"
          : "dotagents",
    fork: fork
      ? {
          repo: source,
          forked_at: iso(installed),
          origin_tool: "dotagents",
          origin_source: source,
          base_commit: hex(index, 12).padEnd(40, "0"),
        }
      : null,
    description: broken ? null : DESCRIPTIONS[index % DESCRIPTIONS.length](area, job),
    deployments,
    spec_violations: [...new Set(deployments.flatMap((d) => d.spec_violations))],
    skill_md_tokens: 80 + ((index * 131) % 4200),
    description_tokens: 14 + ((index * 7) % 50),
    folder_bytes: 2000 + ((index * 7919) % 190_000),
    file_count: 1 + (index % 14),
    installed_at: iso(installed),
    updated_at: iso(Math.min(now - DAY_MS, installed + (index % 40) * DAY_MS)),
    modified_at: iso(Math.min(now - DAY_MS, installed + (index % 40) * DAY_MS)),
  });
  if (!problem) return built;
  // `scannedSkillHealth` keeps these two, because a fixture has no file text to find them in.
  return {
    ...built,
    health: {
      ...built.health,
      problems: [
        {
          level: "warning",
          code: problem,
          copy: deployments[0].id,
          other_copy: null,
          message: homePath
            ? "SKILL.md:12 uses an absolute path that may not work here."
            : `SKILL.md:9 runs the skill ${area}-toolkit, which is not installed.`,
        },
      ],
    },
  };
}

function pluginSkill(index: number): InstalledSkill {
  const plugin = ["helpdesk-tools", "chart-maker", "notes-sync"][index % 3];
  const name = `${plugin}-${JOBS[index]}`;
  return skill({
    name,
    source: "harborline-plugins",
    source_url: null,
    source_type: "plugin",
    source_kind: "plugin",
    description: `${JOBS[index]} from the ${plugin} plugin.`,
    deployments: [
      deployment({
        agent: "Claude Code",
        scope: "plugin",
        path: `${HARNESS_HOME}/.claude/plugins/cache/harborline/${plugin}/skills/${name}`,
        owner_kind: "plugin",
        mutability: "read-only",
        plugin: {
          harness: "Claude Code",
          id: `${plugin}@harborline`,
          name: plugin,
          marketplace: "harborline",
          version: "2.3.0",
        },
      }),
    ],
  });
}

function parkedSkill(index: number, now: number): InstalledSkill {
  const name = `${AREAS[index * 2]}-archive-${JOBS[index]}`;
  const source = SOURCES[index % SOURCES.length];
  return skill({
    name,
    source,
    source_url: `https://github.com/${source}`,
    description: DESCRIPTIONS[index % DESCRIPTIONS.length](AREAS[index * 2], JOBS[index]),
    parked: true,
    parked_at: iso(now - (index * 3 + 1) * DAY_MS),
    deployments: [
      deployment({
        agent: "parked",
        scope: "parked",
        path: `${HARNESS_HOME}/.agents/skills-parked/universal/${name}`,
        parked_origin: { kind: "universal", scope: "global", project_path: null },
      }),
    ],
  });
}

/** How many of every 20 uses each agent makes. */
const AGENT_SHARE = [
  ...Array.from({ length: 12 }, () => "claude-code"),
  ...Array.from({ length: 5 }, () => "codex"),
  "opencode",
  "pi",
  "grok-build",
];

/** 30 days of uses of the used skills: a few do most of the work, and most uses happen in a
 * worktree, so they count for its repository. */
function largeInvocations(skills: InstalledSkill[], now: number): SkillSnapshot["invocations"] {
  const nowHour = Math.floor(now / HOUR_MS);
  return skills.map((item, rank) => {
    const uses = Math.max(1, Math.round(620 / (rank + 1.4)));
    const hours = new Map<string, SkillSnapshot["invocations"][number]["by_hour"][number]>();
    for (let use = 0; use < uses; use++) {
      const mixed = use * 37 + rank * 11;
      const hour = nowHour - (mixed % 30) * 24 - (mixed % 11);
      // `use / 30` moves one agent on after each round of days, so every agent has recent uses.
      const harness = AGENT_SHARE[(use * 7 + Math.floor(use / 30) + rank * 3) % AGENT_SHARE.length];
      const project_path =
        mixed % 5 === 0
          ? PROJECTS[mixed % PROJECTS.length]
          : repoOf(WORKTREES[mixed % WORKTREES.length]);
      const trigger = mixed % 4 === 0 ? ("user" as const) : ("agent" as const);
      const key = `${hour}|${harness}|${project_path}|${trigger}`;
      const row = hours.get(key);
      if (row) row.count += 1;
      else hours.set(key, { hour, harness, trigger, project_path, count: 1 });
    }
    const by_hour = [...hours.values()].sort((a, b) => b.hour - a.hour);
    const within = (days: number) =>
      by_hour.reduce((sum, row) => (nowHour - row.hour < days * 24 ? sum + row.count : sum), 0);
    const tally = (key: (row: (typeof by_hour)[number]) => string) => {
      const counts: Record<string, number> = {};
      for (const row of by_hour) counts[key(row)] = (counts[key(row)] ?? 0) + row.count;
      return counts;
    };
    const triggers = tally((row) => row.trigger);
    return {
      skill: item.name,
      last_24_hours: within(1),
      last_7_days: within(7),
      last_14_days: within(14),
      last_30_days: within(30),
      last_used: iso(by_hour[0].hour * HOUR_MS),
      by_project_30_days: tally((row) => row.project_path ?? ""),
      by_day: tally((row) => iso(row.hour * HOUR_MS).slice(0, 10)),
      by_harness_30_days: tally((row) => row.harness),
      by_trigger_30_days: { user: triggers.user ?? 0, agent: triggers.agent ?? 0, file_read: 0 },
      by_hour,
    };
  });
}

/** The skills `harness` used in the last `hours`, the latest use first. */
function usedWithin(snapshot: SkillSnapshot, harness: string, hours: number) {
  const since = Math.floor(Date.parse(snapshot.scanned_at) / HOUR_MS) - hours;
  return snapshot.invocations
    .flatMap(({ skill: name, by_hour }) => {
      const rows = by_hour.filter((row) => row.harness === harness && row.hour > since);
      if (rows.length === 0) return [];
      const uses = rows.reduce((sum, row) => sum + row.count, 0);
      return [{ skill: name, uses, last: rows[0].hour }];
    })
    .sort((a, b) => b.last - a.last);
}

/** The persona's snapshot. `outdated` gives a skill an update, as the other personas do. */
export function largeEstate(outdated: (skill: InstalledSkill) => InstalledSkill): SkillSnapshot {
  const base = buildHarnessSnapshot();
  const now = Date.parse(base.scanned_at);
  const firstUpdate = BROKEN + WARNINGS - UPDATES_WITH_WARNING - NO_UPDATE_IN_OVERLAP;
  const skills: InstalledSkill[] = [];
  let updates = 0;
  for (let index = 0; index < SKILLS; index++) {
    const item = largeSkill(index, now);
    const next = index >= firstUpdate && updates < UPDATES ? outdated(item) : item;
    if (next.has_update) updates++;
    skills.push(next);
  }
  // Used skills come from every part of the list, so a broken or outdated skill can be used too.
  // The most used come from the middle of the list, which has no broken skill.
  const inUse = skills.filter((_, index) => (index * 7) % SKILLS < USED);
  const used = [...inUse.slice(USED / 2), ...inUse.slice(0, USED / 2)];
  const invocations = largeInvocations(used, now);
  const heatmap: Record<string, number> = {};
  for (const row of invocations)
    for (const [day, count] of Object.entries(row.by_day))
      heatmap[day] = (heatmap[day] ?? 0) + (count ?? 0);
  return {
    ...base,
    skills: [
      ...skills,
      ...Array.from({ length: 15 }, (_, index) => pluginSkill(index)),
      ...Array.from({ length: 12 }, (_, index) => parkedSkill(index, now)),
    ],
    projects: PROJECTS,
    project_folders: [...PROJECTS, ...WORKTREES],
    project_repos: Object.fromEntries(WORKTREES.map((folder) => [folder, repoOf(folder)])),
    invocations,
    agents_with_history: ["claude-code", "codex", "opencode", "pi", "grok-build"],
    heatmap: { days: heatmap },
    update_check: { ...base.update_check, updates_available: updates },
  };
}

/** The update check as it stands after some sources could not be read. */
export const LARGE_ESTATE_STATUS: BackgroundStatus = {
  revision: 1,
  tasks: [
    {
      worker: "update_check",
      running: false,
      last_started_at: iso(Date.now() - 190_000),
      last_finished_at: iso(Date.now() - 120_000),
      last_error:
        "tidewater-sample/platform-skills: gh: HTTP 403: API rate limit exceeded; cinder-sample/data-skills: HTTP 404; juniper-sample/mobile-skills: lookup timed out after 20s",
    },
  ],
};

/** The comparison's answer for each unused skill: 1 to park, 146 to keep and the rest unclear. */
export function largeEstateCompare(unused: string[], used: string[]): Map<string, SkillCompare> {
  return new Map(
    unused.map((name, index): [string, SkillCompare] => {
      if (index === 0)
        return [
          name,
          {
            advice: "park",
            why: "No agent used it in 30 days, and no skill points to it.",
            agents: {},
            days_here: 96,
          },
        ];
      if (index <= 146) {
        const from = used[index % used.length];
        return [
          name,
          {
            advice: "keep",
            why: `No uses, but ${from} points to it.`,
            agents: {},
            linked_from: [from],
            days_here: 60,
          },
        ];
      }
      const days = 3 + ((index * 5) % 50);
      return [
        name,
        {
          advice: "not_enough_evidence",
          why:
            days < 30
              ? `No uses, but it is only ${days} days old here.`
              : "No uses in 30 days; compare 30 days to decide.",
          agents: {},
          days_here: days,
        },
      ];
    }),
  );
}

const TASKS = [
  "You are working in an isolated worktree. Read the plan, then build step 2 only and push the branch. Do not open a pull request. When you are done, report the files you changed, the checks you ran and what is left.",
  "Review the diff of this branch against main. Report only problems a user would meet in normal use.",
  "fix the failing checkout test",
  "Continue from where the last session stopped. The branch has one commit that is not pushed.",
  "why is the cart total wrong when a coupon is removed?",
];

function largeSessions(
  harness: string,
  snapshot: SkillSnapshot,
  count: number,
  minutesApart: number,
): SessionSummary[] {
  const skills = snapshot.skills.filter((item) => !item.parked);
  const now = Date.now();
  const codex = harness === "codex";
  const saved = harness === "opencode" || harness === "pi";
  const listed = skills.slice(0, codex ? 312 : saved ? 428 : 181);
  const entries = listed.map((item) => ({
    skill: item.name,
    listed_as: codex ? ("name_and_path" as const) : ("described" as const),
    description_index: codex ? null : 0,
    locator: saved ? item.deployments[0].path : undefined,
  }));
  // Only uses that Home also counts, so the two screens agree.
  const recent = usedWithin(snapshot, harness, Math.ceil((count * minutesApart) / 60));
  const used = recent.flatMap((row) => listed.filter((item) => item.name === row.skill));
  return Array.from({ length: count }, (_, index) => {
    const turn = Math.floor(index / 14);
    const uses = !saved && index % 14 === 3 ? used.slice(turn, turn + 1) : [];
    const missed = !saved && index % 33 === 8 ? listed.slice(index % 60, (index % 60) + 1) : [];
    return {
      harness,
      id: `${hex(index, 8)}-${hex(index + 5, 4)}-${hex(index + 9, 4)}`,
      transcript: `${HARNESS_HOME}/.${harness}/sessions/${hex(index, 10)}.jsonl`,
      agent_name: saved ? "build" : null,
      project_path:
        index % 17 === 6
          ? PROJECTS[(index * 3) % PROJECTS.length]
          : WORKTREES[(index * 3) % WORKTREES.length],
      at: iso(now - index * minutesApart * 60_000),
      model: null,
      prompt: saved ? null : TASKS[index % TASKS.length],
      listing_recorded: true,
      listed: listed.length,
      described: codex ? 0 : listed.length,
      name_and_path: codex ? listed.length : 0,
      name_only: 0,
      entries,
      used: uses.map((item) => ({
        skill: item.name,
        listed_as: codex ? ("name_and_path" as const) : ("described" as const),
        trigger: "agent" as const,
      })),
      missed: missed.map((item) => ({
        skill: item.name,
        listed_as: codex ? ("name_and_path" as const) : ("described" as const),
        score: 9.5,
        words: item.name.split("-").slice(0, 2),
      })),
    };
  });
}

/** The newest `limit` sessions of each agent, nearly all in worktrees and without a skill use. */
export function largeEstateSessions(snapshot: SkillSnapshot, limit: number): SkillSessionsReport {
  const plans: [string, number, number, AgentSessions["records"], string][] = [
    [
      "claude-code",
      Math.min(limit, 500),
      4,
      "listing_and_uses",
      "Skill Studio reads listings and skill uses when present in Claude Code sessions from the last 30 days.",
    ],
    [
      "codex",
      Math.min(limit, 500),
      7,
      "listing_and_uses",
      "Skill Studio reads listings and skill uses when present in Codex sessions from the last 30 days.",
    ],
    [
      "opencode",
      Math.min(limit, 44),
      260,
      "saved_guidance",
      "Latest saved skill guidance for each OpenCode session and agent. It reflects the permissions and auto-invocation settings when saved.",
    ],
    [
      "pi",
      Math.min(limit, 18),
      900,
      "saved_guidance",
      "Latest saved skills section on each pi session’s active branch. Extensions can override the prompt sent to the provider.",
    ],
    [
      "grok-build",
      0,
      1,
      "uses_only",
      "Skill Studio does not yet read saved listings for Grok Build.",
    ],
  ];
  const sessions: SessionSummary[] = [];
  const agents: AgentSessions[] = [];
  const rollups: SkillSessionRollup[] = [];
  for (const [harness, count, minutes, records, note] of plans) {
    const own = largeSessions(harness, snapshot, count, minutes);
    sessions.push(...own);
    agents.push({
      harness,
      records,
      note,
      doc: "https://agentskills.io",
      captured_descriptions: ["Runs the steps in order and reports what changed."],
      sessions_read: own.length,
      sessions_with_listing: own.length,
      sessions_with_use: own.filter((session) => session.used.length > 0).length,
      sessions_with_miss: own.filter((session) => session.missed.length > 0).length,
    });
    if (records !== "listing_and_uses") continue;
    const tally = (key: "used" | "missed") => {
      const counts = new Map<string, number>();
      for (const session of own)
        for (const row of session[key]) counts.set(row.skill, (counts.get(row.skill) ?? 0) + 1);
      return counts;
    };
    const used = tally("used");
    const missed = tally("missed");
    for (const entry of own[0]?.entries ?? []) {
      const uses = used.get(entry.skill) ?? 0;
      const misses = missed.get(entry.skill) ?? 0;
      rollups.push({
        harness,
        name: entry.skill,
        path: null,
        described: harness === "codex" ? 0 : own.length,
        truncated: 0,
        name_and_path: harness === "codex" ? own.length : 0,
        name_only: 0,
        not_listed: 0,
        used: uses,
        used_name_only: 0,
        used_not_listed: 0,
        missed: misses,
        now: harness === "codex" ? "name_and_path" : "described",
        reach: null,
        flags: [
          ...(uses === 0 ? ["listed_never_used" as const] : []),
          ...(misses > 0 ? ["possibly_missed" as const] : []),
        ],
      });
    }
  }
  return { history_days: 30, skills: rollups, sessions, agents };
}

/** PRs and pushes of a busy week: many sessions, few with a skill before them. */
export function largeEstateActions(
  snapshot: SkillSnapshot,
  harness: string,
  limit: number,
): SessionActionReport {
  const skills = usedWithin(snapshot, harness, 7 * 24)
    .sort((a, b) => b.uses - a.uses)
    .slice(0, 3);
  // Each session pushes, then opens a PR, so both come after the same skills. Every fourth session
  // used a skill, and never more sessions than Home counts uses of it.
  const skillsIn = (session: number) =>
    session % 4 === 0
      ? skills
          .slice(0, 1 + (session % 3))
          .flatMap((row) => (session / 4 < row.uses ? [row.skill] : []))
      : [];
  const attempts = Array.from({ length: 86 }, (_, index) => ({
    harness,
    session: Math.floor(index / 2) + 1,
    action: index % 2 === 0 ? ("push" as const) : ("pr_create" as const),
    status: index % 9 === 4 ? ("unknown" as const) : ("confirmed" as const),
    skills_before: skillsIn(Math.floor(index / 2)),
  }));
  const tally = (action: "push" | "pr_create") => {
    const counts: Record<string, number> = {};
    for (const attempt of attempts)
      if (attempt.action === action && attempt.status === "confirmed")
        for (const name of attempt.skills_before) counts[name] = (counts[name] ?? 0) + 1;
    return counts;
  };
  const count = (action: string, status: string) =>
    attempts.filter((attempt) => attempt.action === action && attempt.status === status).length;
  return {
    sessions_read: { [harness]: limit },
    history_days: 30,
    limit_per_agent: limit,
    coverage: "Reads Git, GitHub CLI and T3 calls. Complex scripts and shell chains can be missed.",
    window: { days: 7, undated: 12 },
    confirmed: count("pr_create", "confirmed"),
    failed: 0,
    unknown: count("pr_create", "unknown"),
    confirmed_by_skill: tally("pr_create"),
    pushes: {
      confirmed: count("push", "confirmed"),
      unchanged: 0,
      failed: 0,
      unknown: count("push", "unknown"),
      confirmed_by_skill: tally("push"),
    },
    attempts,
  };
}

/** 160 changes over 60 days, newest first: mostly updates that ran in batches. */
export function largeEstateEvents(snapshot: SkillSnapshot): SkillEvent[] {
  const now = Date.parse(snapshot.scanned_at);
  const kinds = ["update", "update", "update", "install", "park", "invocation_change", "remove"];
  const own = snapshot.skills.slice(0, SKILLS);
  return Array.from({ length: 160 }, (_, index) => ({
    id: `evt:v1/large/${index}`,
    ts: iso(now - Math.floor(index / 9) * 3 * DAY_MS - (index % 9) * 40_000 - 2 * HOUR_MS),
    kind: kinds[Math.floor(index / 4) % kinds.length],
    skill: own[(index * 29) % own.length].name,
    harness: null,
    scope: "global",
    project_path: null,
    status: "done",
    restorable: index < 120,
    force_restorable: index < 120,
    reverted_by: index % 31 === 7 ? `evt:v1/large/undo-${index}` : null,
  }));
}
