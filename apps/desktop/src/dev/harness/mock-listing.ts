// ============================================================================
// Skill Studio - Dev Harness Listing
// The harness answer for `skill_listing`: two listing estimates and a Grok Build folder scan.
// Claude keeps descriptions in skill
// order while they fit 1,000,000 tokens x 3 characters x the fraction, the
// shape of `skill_studio_core::listing_visibility`; enough for the view's flow.
// Each agent lists only the copies in the folders it reads, as the core does.
// ============================================================================

import { deploymentLabelFromAgentId } from "@skill-studio/lib";
import type {
  HarnessListing,
  InstalledSkill,
  ListingEntry,
  ListingReport,
  SkillSnapshot,
} from "@skill-studio/lib";

const CONTEXT_TOKENS = 1_000_000;

/** The deployment labels of the global folders each estimated agent reads. */
const READS = new Map([
  ["claude-code", new Set(["Claude Code"])],
  ["codex", new Set(["shared", "Codex"])],
]);

/** What Codex charges for one skill's name and path, and for its skill roots table, in tokens. */
const CODEX_LINE = 17;
const CODEX_ROOTS = 212;

function entries(
  snapshot: SkillSnapshot,
  budget: number,
  harness: string,
  codexDescribes: boolean,
): ListingEntry[] {
  const reads = READS.get(harness) ?? new Set(["shared"]);
  const copyOf = (skill: InstalledSkill) =>
    // The core skips a copy whose link points nowhere, so a broken copy is not listed.
    skill.deployments.find(
      (d) => d.scope === "global" && reads.has(d.agent) && !d.symlink_is_broken,
    );
  const skills = snapshot.skills.filter((skill) => copyOf(skill));
  let left = budget - skills.reduce((sum, s) => sum + s.name.length + 3, 0);
  let codexLeft = budget - CODEX_ROOTS;
  return skills.map((skill) => {
    const full = skill.description?.length ?? 0;
    const hidden = skill.parked || skill.invocation === "user-only";
    // Codex since 0.176 lists skills by name and path, and leaves out those past the budget.
    const omitsDescriptions = harness === "codex" && !codexDescribes;
    if (omitsDescriptions && !hidden) codexLeft -= CODEX_LINE;
    const fits = !hidden && !omitsDescriptions && full > 0 && full + 2 <= left;
    if (fits) left -= full + 2;
    const state = hidden
      ? "hidden"
      : omitsDescriptions
        ? codexLeft < 0
          ? "omitted"
          : "name_and_path"
        : fits
          ? "described"
          : "name_only";
    return {
      name: skill.name,
      path: copyOf(skill)?.path ?? null,
      state,
      hidden_reason: skill.parked ? "parked" : hidden ? "manual-only" : null,
      shown_description_chars: fits ? full : 0,
      full_description_chars: full,
      usage_score: 0,
      observed: state,
      scanned: true,
      observed_description_chars: null,
      invocation_mismatch: null,
    };
  });
}

function codexThresholds(
  list: ListingEntry[],
  budget: number,
  codexDescribes: boolean,
): NonNullable<HarnessListing["thresholds"]> {
  const shared = { roots_table_cost: CODEX_ROOTS, average_line_cost: CODEX_LINE, cap: 10000 };
  if (codexDescribes)
    return {
      ...shared,
      tier: "descriptions_shortened",
      full_cost: 22042,
      names_only_cost: 3214,
      average_description_chars: 48,
      summary:
        "Every skill is listed, and descriptions are cut to about 48 characters. 16,602 more tokens would keep every description whole. 2,226 tokens are left before Codex drops all descriptions, about 130 more skills. The setting is capped at 10,000 tokens.",
    };
  const cost = CODEX_ROOTS + CODEX_LINE * list.filter((e) => e.state !== "hidden").length;
  const omitted = list.filter((e) => e.state === "omitted").length;
  const room = omitted
    ? `${omitted} skills are left out. ${(cost - budget).toLocaleString()} more tokens would list every skill.`
    : `Every skill fits, and ${(budget - cost).toLocaleString()} tokens are left.`;
  return {
    ...shared,
    tier: "descriptions_off",
    full_cost: cost,
    names_only_cost: cost,
    average_description_chars: 0,
    summary: `Codex lists each skill by name and path, without its description. ${room} The setting is capped at 10,000 tokens.`,
  };
}

function row(
  harness: string,
  budget: number,
  unit: string,
  snapshot: SkillSnapshot,
  configuredTokens: string | null = null,
  codexDescribes = false,
): HarnessListing {
  const list = entries(snapshot, budget, harness, codexDescribes);
  const codexState = codexDescribes ? "name_only" : "name_and_path";
  if (harness === "codex") {
    list.push({
      name: "skill-installer",
      path: "~/.codex/skills/.system/skill-installer",
      state: codexState,
      hidden_reason: null,
      shown_description_chars: 0,
      full_description_chars: 0,
      usage_score: null,
      observed: codexState,
      scanned: false,
      observed_description_chars: 0,
      invocation_mismatch: null,
    });
  }
  return {
    harness,
    evidence: "preview",
    scope: { scope: "global" },
    budget,
    budget_unit: unit,
    full_size: list.reduce((sum, e) => sum + e.name.length + e.full_description_chars + 4, 0),
    budget_source: "fixture",
    context_window_tokens: CONTEXT_TOKENS,
    context_source: "fixture catalog",
    uses_default_context_window: false,
    notes: [],
    setting:
      harness === "claude-code"
        ? {
            key: "skillListingBudgetFraction",
            current: String(budget / CONTEXT_TOKENS / 3),
            file: "~/.claude/settings.json",
            chezmoi_source: "~/.local/share/chezmoi/private_dot_claude/private_settings.json.tmpl",
            snippet: `"skillListingBudgetFraction": ${budget / CONTEXT_TOKENS / 3}`,
          }
        : {
            key: "skills.max_context_tokens",
            current: configuredTokens,
            edit_revision: configuredTokens ?? "default",
            file: "~/.codex/config.toml",
            snippet: `[skills]\nmax_context_tokens = ${budget}`,
            chezmoi_source: null,
          },
    observed_session: null,
    thresholds: harness === "codex" ? codexThresholds(list, budget, codexDescribes) : null,
    entries: list,
  };
}

/** A small default budget so a few fixture skills lose their description. */
export function mockListingReport(
  snapshot: SkillSnapshot,
  request: { claude_budget_fraction?: number | null; codex_max_context_tokens?: number | null },
  configuredTokens: string | null = null,
  agents?: string[],
  /** True for a Codex before 0.176, which lists descriptions. */
  codexDescribes = false,
): ListingReport {
  const fraction = request.claude_budget_fraction ?? 0.0001;
  const report: ListingReport = {
    listings: [
      row("claude-code", Math.floor(CONTEXT_TOKENS * 3 * fraction), "characters", snapshot),
      row(
        "codex",
        request.codex_max_context_tokens ?? Number(configuredTokens ?? 5440),
        "tokens",
        snapshot,
        configuredTokens,
        codexDescribes,
      ),
      {
        ...row("grok-build", Number.MAX_SAFE_INTEGER, "characters", snapshot),
        evidence: "discovery",
        setting: null,
        observed_session: null,
        budget: null,
        context_window_tokens: null,
        budget_source: "no known limit",
        context_source: "not used",
        entries: snapshot.skills.flatMap((skill) => {
          const d = skill.deployments.find(
            (copy) =>
              copy.scope === "global" &&
              ["Grok Build", "shared", "Claude Code", "Codex"].includes(copy.agent),
          );
          if (!d) return [];
          const chars = skill.description?.length ?? 0;
          return [
            {
              name: skill.name,
              path: d.path,
              state: skill.parked ? ("hidden" as const) : ("described" as const),
              hidden_reason: skill.parked ? "parked" : null,
              scanned: true,
              observed: null,
              observed_description_chars: null,
              full_description_chars: chars,
              shown_description_chars: skill.parked ? 0 : chars,
              usage_score: null,
              invocation_mismatch: null,
            },
          ];
        }),
      },
    ],
  };
  // A persona with fewer agents gets only their rows, as the real report lists installed agents.
  // Agents with no estimate in this mock (OpenCode, pi) get a folder-scan row like
  // Grok Build's, listing the same global skills, so their counts are not zero.
  if (!agents) return report;
  const scanned = report.listings.find((row) => row.harness === "grok-build");
  const estimated = new Set(report.listings.map((row) => row.harness));
  const kept = new Set(agents);
  const discovered = agents.flatMap((agent) => {
    if (!scanned || estimated.has(agent)) return [];
    // Each agent reads its own folders and the shared one, not Grok Build's.
    const label = deploymentLabelFromAgentId(agent);
    const reads = new Set(
      snapshot.skills.flatMap((skill) =>
        skill.deployments.some(
          (d) =>
            d.scope === "global" &&
            !d.symlink_is_broken &&
            (d.agent === label || d.agent === "shared"),
        )
          ? [skill.name]
          : [],
      ),
    );
    return [
      { ...scanned, harness: agent, entries: scanned.entries.filter((e) => reads.has(e.name)) },
    ];
  });
  return {
    ...report,
    listings: [...report.listings, ...discovered].filter((row) => kept.has(row.harness)),
  };
}
