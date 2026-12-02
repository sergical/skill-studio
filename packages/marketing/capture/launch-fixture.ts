// ============================================================================
// Skill Studio - launch video capture fixture
// The harness estate grown to the size of a heavy user's Mac: 512 skills an
// agent can invoke, 116 of them used in the last 30 days (the author's own
// counts on 2026-11-17). Names and sources are fictional. Most skills are
// linked into several agents' folders, the way `npx skills add` leaves them.
// They were added over two years, and one pack arrived in a single
// `npx skills add` run two weeks ago.
// ============================================================================

import type { InstalledSkill, SkillSnapshot } from "../../lib/src/index.ts";
import {
  buildHarnessSnapshot,
  deployment,
  HARNESS_HOME,
  HARNESS_PROJECT,
  skill,
} from "../../../apps/desktop/src/dev/harness/skill-fixture.ts";

/** 512 that an agent can invoke, plus the harness's two plugin skills. */
const TOTAL_SKILLS = 514;
// Nothing starts parked, so every count on Home is a skill an agent reads.
const USED_SKILLS = 116;

const SINGLE_NAMES = [
  "a11y-audit",
  "api-docs",
  "auth-flows",
  "brand-voice",
  "canvas-design",
  "changelog",
  "code-simplifier",
  "cypress",
  "db-migrate",
  "deploy-preview",
  "design-system",
  "docx",
  "excel-reports",
  "expo-router",
  "figma-handoff",
  "graphql-schema",
  "i18n",
  "internal-comms",
  "k8s-debug",
  "linear-triage",
  "mcp-builder",
  "motion",
  "pdf-tools",
  "playwright",
  "postgres-tuning",
  "pptx",
  "pr-writer",
  "prisma",
  "react-native",
  "seo-audit",
  "skill-creator",
  "slack-gif",
  "storybook",
  "stripe-checkout",
  "supabase",
  "swiftui",
  "tailwind",
  "theme-factory",
  "vitest-setup",
  "webapp-testing",
  "writing-skills",
  "xlsx",
  "zod-schemas",
  "sql-review",
  "load-testing",
  "onboarding-docs",
  "pitch-deck",
  "meeting-notes",
  "rust-clippy",
  "go-lint",
  "docker-compose",
  "helm-charts",
  "sentry-debug",
  "datadog-dash",
  "nextjs-cache",
  "remix-routes",
  "vue-sfc",
  "svelte-kit",
];

/** The pack that one `npx skills add` run installed two weeks ago. */
export const NPX_PACK = "skillhub/cloud";

/** Subjects and the jobs people write skills for, by kind of tool, with the pack they ship in. */
const FAMILIES: { source: string; subjects: string[]; jobs: string[] }[] = [
  {
    source: "skillhub/frameworks",
    subjects: [
      "react",
      "nextjs",
      "vue",
      "svelte",
      "remix",
      "astro",
      "expo",
      "angular",
      "solid",
      "nuxt",
      "django",
      "rails",
      "laravel",
      "fastapi",
      "spring",
      "flask",
      "phoenix",
      "nestjs",
      "express",
      "hono",
      "electron",
      "tauri",
    ],
    jobs: ["patterns", "testing", "upgrade", "perf", "review", "debug", "setup"],
  },
  {
    source: "skillhub/languages",
    subjects: [
      "rust",
      "go",
      "python",
      "typescript",
      "swift",
      "kotlin",
      "java",
      "ruby",
      "elixir",
      "zig",
      "cpp",
      "csharp",
    ],
    jobs: ["style", "review", "testing", "perf", "errors", "lint", "docs"],
  },
  {
    source: "skillhub/databases",
    subjects: [
      "postgres",
      "mysql",
      "sqlite",
      "redis",
      "mongo",
      "clickhouse",
      "snowflake",
      "bigquery",
      "kafka",
      "elastic",
      "duckdb",
      "dynamodb",
    ],
    jobs: ["schema", "migrate", "indexes", "backup", "queries", "review"],
  },
  {
    source: NPX_PACK,
    subjects: [
      "aws",
      "gcp",
      "azure",
      "cloudflare",
      "vercel",
      "fly",
      "k8s",
      "docker",
      "terraform",
      "pulumi",
      "helm",
      "nginx",
      "github-actions",
      "argo",
    ],
    jobs: ["deploy", "debug", "costs", "security", "setup", "review"],
  },
  {
    source: "skillhub/services",
    subjects: [
      "stripe",
      "auth0",
      "clerk",
      "twilio",
      "sendgrid",
      "segment",
      "posthog",
      "sentry",
      "datadog",
      "grafana",
      "launchdarkly",
      "algolia",
    ],
    jobs: ["setup", "webhooks", "debug", "migrate", "audit"],
  },
];

/** A stable 0-to-1 number for a name, so the estate never changes between captures. */
function unit(name: string, salt: string): number {
  let hash = 2166136261;
  for (const char of `${salt}:${name}`) {
    hash = Math.imul(hash ^ char.charCodeAt(0), 16777619);
  }
  return ((hash ^ (hash >>> 15)) >>> 0) / 4294967296;
}

const byUnit = (salt: string) => (a: string, b: string) => unit(a, salt) - unit(b, salt);

const SOURCE_OF = new Map<string, string>(
  FAMILIES.flatMap((family) =>
    family.subjects.flatMap((subject) =>
      family.jobs.map((job): [string, string] => [`${subject}-${job}`, family.source]),
    ),
  ),
);
const FAMILY_NAMES = [...SOURCE_OF.keys()].sort(byUnit("order"));

/** When a skill was added: the npx pack two weeks ago, the others across the 21 months before. */
function addedAt(name: string, source: string): string {
  if (source === NPX_PACK) return new Date(Date.now() - 14 * 86_400_000).toISOString();
  const month = Math.floor(unit(name, "month") * 21);
  const day = 1 + Math.floor(unit(name, "day-added") * 27);
  return new Date(Date.UTC(2025, month, day, 15)).toISOString();
}

/** What each kind of job asks of a skill, for its description. */
const JOB_TEXT = new Map([
  [
    "patterns",
    "write and review code the way the team does: file layout, naming, state and data loading",
  ],
  [
    "testing",
    "add or fix tests: picks the runner, writes the cases, mocks the network and explains each failure",
  ],
  [
    "upgrade",
    "move to the next major version: reads the changelog, finds the breaking changes and updates the code",
  ],
  [
    "perf",
    "find why something is slow: profiles, reads the flame graph and proposes the smallest fix",
  ],
  [
    "review",
    "review a pull request: checks correctness, security and style, and writes the comments",
  ],
  ["debug", "debug a failure from logs, traces or a stack trace, and narrow it to one cause"],
  ["setup", "set up a new project from scratch with sensible defaults, scripts and CI"],
  ["style", "apply the house style: formatting, lint rules, idioms and the patterns to avoid"],
  ["errors", "handle errors well: typed errors, retries, messages a person can act on"],
  ["lint", "configure the linter and fix what it reports without changing behavior"],
  ["docs", "write reference docs and examples that match the code"],
  ["schema", "design or change a schema: tables, keys, constraints and naming"],
  ["migrate", "write a safe migration with a rollback, and test it on a copy of the data"],
  ["indexes", "pick the right indexes from the slow query log and the query plans"],
  ["backup", "set up backups and prove a restore works"],
  ["queries", "write and tune queries, and explain the plan"],
  ["deploy", "deploy a service, roll it back, and check its health after the release"],
  ["costs", "find what drives the bill and cut it without hurting reliability"],
  ["security", "audit access, secrets and network rules, and fix what is open"],
  ["webhooks", "receive webhooks safely: verify signatures, retry and keep events in order"],
  ["audit", "audit how the service is used in the codebase and list what to clean up"],
]);

/** A description about as long as a real one (the six packs measured on 2026-12-01 had a median of 196 characters). */
function describe(name: string): string {
  const cut = name.lastIndexOf("-");
  const job = cut > 0 ? name.slice(cut + 1) : "";
  const subject = cut > 0 ? name.slice(0, cut) : name;
  const task = JOB_TEXT.get(job);
  const lead = task
    ? `Use when you work with ${subject} and need to ${task}.`
    : `Use when you work on ${name.replace(/-/g, " ")}: it explains the steps, the commands to run and the checks to do before you finish.`;
  const extra = [
    " Includes examples, common mistakes and a checklist.",
    " Asks before it changes files.",
    " Works in any repository.",
    "",
  ][Math.floor(unit(name, "extra") * 4)];
  return lead + extra;
}

/**
 * The agents whose own folder `npx skills add -g --all` (1.9.1) links a skill into. Codex, Cursor,
 * OpenCode and pi read the shared ~/.agents/skills folder, so they get no link of their own.
 */
const NPX_LINKED = new Set(["Claude Code", "Grok Build"]);

/** Each agent's global folder, and the share of skills linked into it. */
const AGENT_LINKS = [
  { agent: "Claude Code", dir: ".claude", share: 0.85 },
  { agent: "Codex", dir: ".codex", share: 0.45 },
  { agent: "Cursor", dir: ".cursor", share: 0.3 },
  { agent: "OpenCode", dir: ".config/opencode", share: 0.2 },
  { agent: "pi", dir: ".pi/agent", share: 0.12 },
  { agent: "Grok Build", dir: ".grok", share: 0.1 },
];

function addedSkill(name: string) {
  const library = `${HARNESS_HOME}/.agents/skills/${name}`;
  const source = SOURCE_OF.get(name) ?? "community/skills";
  const added = addedAt(name, source);
  return skill({
    name,
    description: describe(name),
    source,
    source_url: `https://github.com/${source}`,
    source_kind: "skills-sh",
    installed_at: added,
    updated_at: added,
    skill_md_tokens: 40 + (name.length % 7) * 12,
    description_tokens: 14 + (name.length % 5) * 4,
    deployments: [
      deployment({ agent: "shared", scope: "global", path: library, owner_kind: "skills-sh" }),
      ...AGENT_LINKS.filter((link) =>
        source === NPX_PACK ? NPX_LINKED.has(link.agent) : unit(name, link.agent) < link.share,
      ).map((link) =>
        deployment({
          agent: link.agent,
          scope: "global",
          path: `${HARNESS_HOME}/${link.dir}/skills/${name}`,
          owner_kind: "skills-sh",
          is_symlink: true,
          symlink_target: library,
          resolved_path: library,
        }),
      ),
    ],
  });
}

/** One use record for a skill used `count` times, `daysAgo` days before the capture. */
function usedRecently(name: string, count: number, daysAgo: number) {
  const at = new Date(Date.now() - daysAgo * 86_400_000);
  at.setUTCMinutes(0, 0, 0);
  return {
    skill: name,
    total: count,
    last_24_hours: 0,
    last_7_days: daysAgo < 7 ? count : 0,
    last_14_days: daysAgo < 14 ? count : 0,
    last_30_days: count,
    last_used: at.toISOString(),
    by_project_30_days: { [HARNESS_PROJECT]: count },
    by_day: { [at.toISOString().slice(0, 10)]: count },
    by_harness_30_days: { "claude-code": count },
    by_trigger_30_days: { user: 0, agent: count, file_read: 0 },
    by_hour: [
      {
        hour: Math.floor(at.getTime() / 3_600_000),
        harness: "claude-code",
        trigger: "agent" as const,
        project_path: HARNESS_PROJECT,
        count,
      },
    ],
  };
}

/** The harness puts a few OpenCode and pi copies in older folders; move them to the global
 * folders those agents read (`register_agents!` in skill-studio-core). */
const FOLDER_MOVES: [string, string][] = [
  [`${HARNESS_HOME}/.opencode/skills/`, `${HARNESS_HOME}/.config/opencode/skills/`],
  [`${HARNESS_HOME}/.pi/skills/`, `${HARNESS_HOME}/.pi/agent/skills/`],
];

function atRegisteredFolders(item: InstalledSkill): InstalledSkill {
  const move = (path: string) => {
    const hit = FOLDER_MOVES.find(([from]) => path.startsWith(from));
    return hit ? hit[1] + path.slice(hit[0].length) : path;
  };
  return {
    ...item,
    deployments: item.deployments.map((d) => ({ ...d, path: move(d.path) })),
  };
}

/** Harness skills that exist for one e2e test and are not on the launch Mac. `release-notes-draft`
 * (#823) tests Fix's frontmatter repair; on the launch Mac it would add a fourth warning and a
 * name-only skill that the park cannot clear, which no scene shows. */
const E2E_ONLY = new Set(["release-notes-draft"]);

export function buildLaunchSnapshot(): SkillSnapshot {
  const harness = buildHarnessSnapshot();
  const base = {
    ...harness,
    skills: harness.skills
      .filter((item) => !item.parked && !E2E_ONLY.has(item.name))
      .map(atRegisteredFolders),
  };
  const taken = new Set(base.skills.map((item) => item.name));
  const names = [...new Set([...SINGLE_NAMES, ...FAMILY_NAMES])]
    .filter((name) => !taken.has(name))
    .slice(0, TOTAL_SKILLS - base.skills.length);
  // The harness's own skills have copies in projects and in single agents' folders, which a park
  // of the library folder leaves live. They all count as used, so a park of every unused skill
  // leaves exactly the 116 used ones.
  const recent = new Set(
    base.invocations
      .filter((item) => item.last_30_days > 0 && taken.has(item.skill))
      .map((item) => item.skill),
  );
  const harnessIdle = base.skills
    .filter((item) => !recent.has(item.name) && item.source_kind !== "plugin")
    .map((item) => item.name);
  const usedBefore = recent.size + harnessIdle.length;
  // Nothing from the npx pack was ever used: the agent installed it for one question.
  const used = names
    .filter((name) => SOURCE_OF.get(name) !== NPX_PACK)
    .sort(byUnit("used"))
    .slice(0, USED_SKILLS - usedBefore);
  return {
    ...base,
    skills: [...base.skills, ...names.map(addedSkill)],
    invocations: [
      ...base.invocations.filter((item) => !harnessIdle.includes(item.skill)),
      ...harnessIdle.map((name) => usedRecently(name, 1 + Math.floor(unit(name, "count") * 4), 9)),
      ...used.map((name) =>
        usedRecently(
          name,
          1 + Math.floor(unit(name, "count") * 14),
          2 + Math.floor(unit(name, "day") * 26),
        ),
      ),
    ],
  };
}
