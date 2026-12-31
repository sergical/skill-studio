// ============================================================================
// skill-location-status - pure status/model logic for the Locations card,
// ported from apps/desktop/prototypes/locations/prototype.js's "Flat +
// footer" variant against real `Deployment`/`InstalledSkill` data. See
// status-spec.md for the severity ladder, rollup rule, and exact copy this
// follows: one severity dot on the identity icon, facts-only chips, and a
// fixed two-line tooltip shape (what / fix / mono path).
// ============================================================================

import {
  FOLDERS_ALSO_READ,
  agentIdFromDeploymentLabel,
  deploymentDisplayName,
  AGENTS_READING_SHARED_ROOT,
  describeSpecViolations,
  agentDisplayName,
  copiesThatDiffer,
  isResolvedSharedCopy,
  leftBehindPairs,
  hiddenCodeScripts,
  HIDDEN_CODE_FIX,
  HIDDEN_CODE_WHAT,
  homeRelativePath,
  isBlockingSpecViolation,
  isCopyOffForAgent,
  isUnresolvedDeployment,
  specViolationSeverity,
  parentDirectory,
} from "@skill-studio/lib";
import type {
  AgentId,
  Deployment,
  InstalledSkill,
  InvocationPolicy,
  LeftBehindPair,
  LifecycleTarget,
} from "@skill-studio/lib";
import type { TooltipLine } from "../ui/TooltipControl";
import { skillPluginUpdateTargets } from "../../lib/skill-lifecycle-target";
import type { PluginUpdateTarget } from "../../lib/skill-lifecycle-target";

export type StatusLevel = "error" | "warning" | "off";

/** `rollup`/`skillRollup`'s result: the one dot a folder or the whole skill shows, and its tooltip body. */
interface RollupResult {
  level: StatusLevel | null;
  tip: string;
  /** Status word of the condition that set `level`, e.g. "Broken link". */
  status: string | null;
}

const RANK = { error: 3, warning: 2, off: 1 } satisfies Record<StatusLevel, number>;

/** The row caption for a skill an agent's own setting hides, e.g. "Hidden by Codex setting". */
function hiddenBySettingCaption(label: string): string {
  return `Hidden by ${label} setting`;
}

/** The caption of the first condition that carries one, or empty. */
function hiddenCaption(conditions: Condition[]): string {
  return conditions.find((c) => c.caption)?.caption ?? "";
}

/** Every action a Locations row's ⋯ menu (or switch) can trigger - handled by `useLocationActions`. */
export type LocationAction =
  | { kind: "relink"; deployment: Deployment }
  | { kind: "remove-link"; deployment: Deployment }
  | { kind: "edit-skill-md"; path: string }
  | { kind: "reveal"; path: string; label: string }
  | { kind: "open-editor"; path: string; label: string }
  | { kind: "compare" }
  | { kind: "convert-root"; target: LifecycleTarget; harness: AgentId; root: string }
  | { kind: "make-independent-copy"; deployment: Deployment; scopeLabel: string }
  | { kind: "restore-moved"; deployment: Deployment }
  | { kind: "set-plugin-enabled"; deployment: Deployment; enabled: boolean }
  | { kind: "update-plugin"; deployment: Deployment; target: PluginUpdateTarget }
  | { kind: "uninstall-plugin"; deployment: Deployment }
  | { kind: "park"; deployment: Deployment; scopeLabel: string; projectPath: string | null }
  | { kind: "unpark"; deployment: Deployment }
  | { kind: "keep-live"; pair: LeftBehindPair }
  | { kind: "keep-parked"; pair: LeftBehindPair }
  | { kind: "unlist-dotagents"; deployment: Deployment }
  | { kind: "split"; target: LifecycleTarget; projectPath: string | null; readers: AgentId[] }
  | {
      kind: "turn-off-agent";
      homeProject?: string;
      /** The shared folder's lifecycle target - what the backend splits. */
      target: LifecycleTarget;
      agent: AgentId;
      agentLabel: string;
      /** The shared copy "Off everywhere" parks. */
      shared: Deployment;
      scopeLabel: string;
      projectPath: string | null;
    }
  | {
      kind: "turn-on-agent";
      homeProject?: string;
      projectPath: string | null;
      target: LifecycleTarget;
      agent: AgentId;
      agentLabel: string;
      /** The plugin the copy came with. */
      plugin: Deployment["plugin"];
    }
  | { kind: "remove-scope"; scopeLabel: string; projectPath: string | null }
  | { kind: "remove-deployment"; scopeLabel: string; deployment: Deployment }
  | { kind: "install-again" }
  | { kind: "remove-lock-entry" }
  | { kind: "promote-global"; source: string; agents: AgentId[] };

export interface MenuEntry {
  label: string;
  action: LocationAction;
  danger?: boolean;
}

/** One condition a row (or the folder/skill it rolls up into) is in - see status-spec.md §3. */
interface Condition {
  level: StatusLevel;
  /** Stack-glyph/tooltip status word, e.g. "Broken link", "Off". */
  status: string;
  /** Counted-rollup phrase, singular - "1 <phrase> inside:". */
  phrase: string;
  /** Counted-rollup phrase, plural - "N <plural> inside:". */
  plural: string;
  /** Tooltip line 1. */
  what: string;
  /** Tooltip line 2, omitted when the menu's first item already says it. */
  fix?: string;
  /** Tooltip's mono path/target line, when there is one. */
  path?: string;
  /** Takes over the rollup tooltip's first two lines verbatim instead of the counted summary. */
  headline?: boolean;
  menu: MenuEntry[];
  /** Row caption for a skill an agent's own setting hides. */
  caption?: string;
  /** Set when one line in the agent's own settings hides the skill. */
  agentSetting?: true;
  projectSetting?: boolean;
  /** A hint line shown under the menu's first item. */
  hint?: string;
}

interface BaseLocationRow {
  harnessLabel: string;
  path: string;
  /** Relationship word only - status words never live here, see status-spec.md §1. */
  caption: string;
  conditions: Condition[];
  level: StatusLevel | null;
  /** `null` for a synthesized reader row - there is no deployment of its own to act on. */
  deployment: Deployment | null;
  /** Set on a reader row for a copy in another agent's own folder: that copy. */
  readsFrom?: Deployment;
  /** Exact deployment used by lifecycle actions, including synthesized reader rows. */
  lifecycleTarget: LifecycleTarget;
  switchOn: boolean;
  invocation: InvocationPolicy | null;
  /** Set when a parked copy came back at this live copy's origin: the left-behind fix, not Park, acts on the pair. */
  leftBehindLive?: true;
  /** Set on a plugin row whose plugin has an update to install. */
  pluginUpdates?: PluginUpdateTarget[];
}

/** The shared-folder row - its `harness` is the literal `"shared"`, never a real `AgentId`. */
export interface SharedLocationRow extends BaseLocationRow {
  kind: "shared";
  harness: "shared";
}

/** A per-skill link/copy/plugin row, or a synthesized reader row - always a real `AgentId`. */
export interface AgentLocationRow extends BaseLocationRow {
  kind: "link" | "copy" | "plugin" | "reader";
  harness: AgentId;
}

/** A parked copy: its own row with "Turn on", labelled by the folder it was parked from. */
export interface ParkedLocationRow extends BaseLocationRow {
  kind: "parked";
  harness: AgentId | "shared";
  /** The live copy that came back at the same origin, or `null` when nothing sits there. */
  liveCopy: Deployment | null;
  /** The pair "Keep live" and "Keep parked" act on - set with `liveCopy`. */
  leftBehind: LeftBehindPair | null;
}

/** One row on the flat card: the Universal folder, a per-skill link, a copy, a plugin, a synthesized always-reads-the-folder reader, or a parked copy. */
export type LocationRow = LiveLocationRow | ParkedLocationRow;

/** Every row of a live copy, link, plugin or reader - what `ScopeGroup.rows` holds. */
export type LiveLocationRow = SharedLocationRow | AgentLocationRow;

/** One scope block on the card: Global (folds in plugin deployments), or one project. Parked copies sit in the block of the scope they were parked from. */
export interface ScopeGroup {
  label: string;
  isGlobal: boolean;
  projectPath?: string;
  shared: LocationRow | null;
  rows: LiveLocationRow[];
  /** Parked copies of this scope, below the live rows. */
  parked: ParkedLocationRow[];
  folderLevel: StatusLevel | null;
  folderTip: string;
}

/** One Invocation footer row for a deployment with its own SKILL.md. */
export interface InvocationFile {
  scopeLabel: string;
  kind: "shared" | "copy" | "plugin";
  harness: AgentId | "shared";
  name: string;
  path: string;
  level: StatusLevel | null;
  tip: string;
  chip: "plugin" | null;
  invocation: InvocationPolicy;
  /** False for a plugin file, managed Project Universal folder, or managed copy. */
  editable: boolean;
  /** Set alongside `editable: false` - why the segmented control is disabled. */
  disabledReason?: string;
  caption: string;
  deployment: Deployment;
}

/**
 * `buildInvocationFiles`'s per-file editable/disabledReason call: a file's
 * provenance is its own `plugin` field when set, otherwise its own
 * `owner_kind` (`hasUpstreamOwner`). The global Universal folder is always editable. A
 * managed deployment forks before editing, as in the SKILL.md editor. Managed
 * Project Universal folders and managed copies are not editable because the
 * next sync or update would overwrite the changes.
 */
function fileEditability(
  kind: "shared" | "copy" | "plugin",
  isGlobal: boolean,
  deployment: Deployment,
): Pick<InvocationFile, "editable" | "disabledReason"> {
  if (kind === "plugin") {
    return {
      editable: false,
      disabledReason: `Managed by ${deployment.plugin?.name ?? "a plugin"}; changes would be overwritten on update`,
    };
  }
  if (kind === "shared" && isGlobal) return { editable: true };
  if (!hasUpstreamOwner(deployment)) return { editable: true };
  const managedSource = deployment.owner_kind === "skills-sh" ? "skills.sh" : "dotagents";
  return {
    editable: false,
    disabledReason: `Managed by ${managedSource}; changes would be overwritten on update`,
  };
}

/**
 * True when an update would write over this deployment: its own `owner_kind`
 * is skills.sh or dotagents. The skill's `source_kind` is not enough - a
 * deployment no ledger row claims is `ambiguous`, and the skill still reads
 * as dotagents; forking such a folder is refused, and it has no upstream to
 * protect.
 */
export function hasUpstreamOwner(deployment: Deployment): boolean {
  return (
    deployment.owner_kind === "skills-sh" ||
    deployment.owner_kind === "dotagents" ||
    deployment.owner_kind === "wildcard-dotagents"
  );
}

const harnessLabelFromAgent = (agent: string): string =>
  agent === "shared" ? "Universal folder" : deploymentDisplayName(agent);

function harnessId(agent: string): AgentId | null {
  const id = agentIdFromDeploymentLabel(agent);
  return id === "shared" || id === null ? null : id;
}

/** "Missing description", "Missing name", etc, folded into the fixed sentence shapes from status-spec.md §5. */
function specCondition(violations: string[], deployment: Deployment): Condition | null {
  const relevant = violations.filter((v) => specViolationSeverity(v) !== "note");
  if (relevant.length === 0) return null;
  const blocking = relevant.some(isBlockingSpecViolation);
  const sentence = describeSpecViolations(relevant);
  const { path } = deployment;
  const reveal: MenuEntry = {
    label: "Reveal in Finder",
    action: { kind: "reveal", path, label: "the copy" },
  };
  const menu: MenuEntry[] = deployment.plugin
    ? [reveal]
    : [{ label: "Edit SKILL.md", action: { kind: "edit-skill-md", path } }, reveal];
  const fix = deployment.plugin
    ? `Managed by ${deployment.plugin.name}. Ask the plugin author to fix it.`
    : "Edit SKILL.md.";
  return blocking
    ? {
        level: "error",
        status: "Spec violation",
        phrase: "skipped by some agents",
        plural: "skipped by some agents",
        what: `SKILL.md: ${sentence}`,
        fix,
        menu,
      }
    : {
        level: "warning",
        status: "Spec warning",
        phrase: "to check",
        plural: "to check",
        what: `SKILL.md: ${sentence} The skill still loads.`,
        fix,
        menu: [menu[0]],
      };
}

/** Scripts of this copy that unpack hidden text and run it as code. */
function hiddenCodeConditions(skill: InstalledSkill, deployment: Deployment): Condition[] {
  return hiddenCodeScripts(skill).flatMap(({ script, copy }) => {
    if (copy !== deployment.id) return [];
    return [
      {
        level: "warning",
        status: "Hidden code",
        phrase: "script that hides its code",
        plural: "scripts that hide their code",
        what: `${script} ${HIDDEN_CODE_WHAT}`,
        fix: HIDDEN_CODE_FIX,
        headline: true,
        menu: [
          {
            label: "Reveal in Finder",
            action: { kind: "reveal", path: deployment.path, label: "the copy" },
          },
        ],
      },
    ];
  });
}

/** Hidden by the agent's own setting. The row's switch turns it back on (`turnOnActionFor`). */
function hiddenBySetting(
  agent: AgentId,
  label: string,
  verb: string,
  deployment: Deployment,
): Condition {
  // The scan sends the path it read, which honours CODEX_HOME and XDG_CONFIG_HOME.
  const setting = deployment.agent_settings?.find((each) => each.agent === agent);
  const path = setting?.file;
  const config = path ? { path, file: path.slice(path.lastIndexOf("/") + 1) } : null;
  return {
    level: "off",
    status: "Off",
    phrase: "off",
    plural: "off",
    caption: setting?.project ? "Off in this repo" : hiddenBySettingCaption(label),
    agentSetting: true,
    projectSetting: Boolean(setting?.project),
    what: `${hiddenBySettingCaption(label)} — ${verb} ${config ? homeRelativePath(config.path) : "its config file"}.`,
    menu: config
      ? [
          {
            label: `Open ${config.file}`,
            action: { kind: "open-editor", path: config.path, label: config.file },
          },
        ]
      : [],
  };
}

/** Off for one harness deployment - which mechanism `disabled_by` names decides the sentence and the fix. */
function offCondition(deployment: Deployment): Condition {
  const label = harnessLabelFromAgent(deployment.agent);
  const base = { level: "off" as const, status: "Off", phrase: "off", plural: "off" };
  switch (deployment.disabled_by) {
    case "codex-config":
      return hiddenBySetting("codex", "Codex", "switched off in", deployment);
    case "opencode-permission":
      return hiddenBySetting("opencode", "OpenCode", "denied in", deployment);
    case "claude-skill-overrides":
      return hiddenBySetting("claude-code", "Claude Code", "switched off in", deployment);
    case "pi-settings":
      return hiddenBySetting("pi", "pi", "switched off in", deployment);
    case "grok-config":
      return hiddenBySetting("grok-build", label, "switched off in", deployment);
    case "claude-link-removed":
      return {
        ...base,
        what: "Off for Claude Code — the link under ~/.claude/skills was removed.",
        menu: [],
      };
    case "claude-plugin-disabled":
      return {
        ...base,
        what: `Off because the ${deployment.plugin?.name ?? "plugin"} plugin is disabled in Claude Code.`,
        menu: [],
      };
    case "studio-moved":
    default: {
      const parent = homeRelativePath(parentDirectory(deployment.path));
      // `restore_moved_deployment` refuses a Copy-owned row: restoring it would leave the fork registry's entry stale.
      const restorable = deployment.owner_kind !== "copy";
      return {
        ...base,
        what: `Off for ${label} — moved into .skill-studio-disabled.`,
        fix: restorable
          ? undefined
          : "This copy is tracked by the fork registry; restore it by hand.",
        menu: restorable
          ? [{ label: `Move back for ${label}`, action: { kind: "restore-moved", deployment } }]
          : [],
        hint: restorable ? `Moves it back into ${parent}.` : undefined,
      };
    }
  }
}

/** Hidden for a synthesized reader row by the agent's own config. */
function readerOffCondition(agent: AgentId, copy: Deployment): Condition {
  const verb = agent === "opencode" ? "denied in" : "switched off in";
  return hiddenBySetting(agent, agentDisplayName(agent), verb, copy);
}

/**
 * A row for each agent with no row yet that reads one of `copies` in another agent's own folder.
 * An agent that reads two of them gets the one it still has on.
 */
function otherFolderReaders(copies: Deployment[], covered: ReadonlySet<string>): LiveLocationRow[] {
  const readable = copies.filter(
    (d) => !d.plugin && !isUnresolvedDeployment(d) && d.disabled_by !== "studio-moved",
  );
  return [...FOLDERS_ALSO_READ].flatMap(([agent, owners]): LiveLocationRow[] => {
    if (covered.has(agent)) return [];
    const read = readable.filter((d) => owners.some((owner) => owner === harnessId(d.agent)));
    const from = read.find((d) => !isCopyOffForAgent(d, agent)) ?? read[0];
    if (!from) return [];
    const isOff = isCopyOffForAgent(from, agent);
    const conditions = isOff ? [readerOffCondition(agent, from)] : [];
    return [
      {
        kind: "reader",
        harness: agent,
        harnessLabel: agentDisplayName(agent),
        path: from.path,
        caption: hiddenCaption(conditions) || `Reads ${harnessLabelFromAgent(from.agent)}'s folder`,
        conditions,
        level: topLevel(conditions),
        deployment: null,
        readsFrom: from,
        lifecycleTarget: { deployment_id: from.id },
        switchOn: !isOff,
        invocation: null,
      },
    ];
  });
}

/** A global Universal skill Claude Code cannot see: `~/.claude/skills` is a real folder (or missing) with no entry for it. */
function claudeNotLinkedCondition(): Condition {
  return {
    level: "off",
    status: "Not linked",
    phrase: "not linked",
    plural: "not linked",
    what: "Off for Claude Code — not linked from ~/.claude/skills.",
    menu: [],
  };
}

/** Only a copy `agents.lock` still names reads as dotagents-owned; install-aware Park drops that row. */
function isStillInDotagents(parked: Deployment): boolean {
  return parked.owner_kind === "dotagents" || parked.owner_kind === "wildcard-dotagents";
}

/** A parked copy with no live copy at its origin: quiet, and the fix is "Turn on". */
function parkedCondition(deployment: Deployment): Condition {
  return {
    level: "off",
    status: "Parked",
    phrase: "parked",
    plural: "parked",
    what: "Parked — turned off for every agent that read this copy.",
    fix: "Turn it on to move it back.",
    menu: [{ label: "Turn on", action: { kind: "unpark", deployment } }],
  };
}

/** A parked copy `agents.lock` still names: the next `dotagents install` would bring the skill back. */
function parkedStillInDotagentsCondition(deployment: Deployment): Condition {
  return {
    level: "warning",
    status: "Still in dotagents",
    phrase: "parked copy dotagents would install again",
    plural: "parked copies dotagents would install again",
    what: "dotagents still lists this parked skill, so its next install brings it back.",
    fix: "Stop dotagents installing it; the parked copy stays.",
    menu: [
      {
        label: "Stop dotagents installing it",
        action: { kind: "unlist-dotagents", deployment },
      },
    ],
  };
}

/** A parked copy whose origin has a live copy again: the two need one decision. Agents still
 * load the live copy, so it is a warning, as Home and the core rules count it. */
function leftBehindCondition(pair: LeftBehindPair): Condition {
  return {
    level: "warning",
    status: "Parked copy left behind",
    phrase: "parked copy left behind",
    plural: "parked copies left behind",
    what: "A live copy came back where this copy was parked.",
    fix: "Keep the live copy or the parked one.",
    menu: [
      { label: "Keep live", action: { kind: "keep-live", pair } },
      { label: "Keep parked", action: { kind: "keep-parked", pair } },
    ],
  };
}

interface GroupContext {
  scopeKey: string;
  driftReference: Deployment | null;
  driftSet: Set<Deployment>;
}

/** The copy a drifted copy differs from, named from the drifted copy's own scope block. */
function driftReferenceName(reference: Deployment | null, ctx: GroupContext): string {
  if (!reference) return "the other copies";
  const sameScope = scopeKeyOf(reference) === ctx.scopeKey;
  const where = sameScope ? "" : ` in ${scopeLabelOf(scopeKeyOf(reference))}`;
  return reference.agent === "shared"
    ? `the Universal folder${where}`
    : `the ${harnessLabelFromAgent(reference.agent)} copy${where}`;
}

function driftCondition(deployment: Deployment, ctx: GroupContext): Condition {
  const reference = ctx.driftReference;
  const what = `This copy differs from ${driftReferenceName(reference, ctx)}.`;
  const label = harnessLabelFromAgent(deployment.agent);
  return {
    level: "warning",
    status: "Copies differ",
    phrase: "copy differs",
    plural: "copies differ",
    what,
    fix: "Compare copies to see the changes.",
    menu: [
      {
        label:
          reference?.agent === "shared" ? "Compare with the Universal folder…" : "Compare copies…",
        action: { kind: "compare" },
      },
      { label: "Reveal in Finder", action: { kind: "reveal", path: deployment.path, label } },
      // "Delete copy" is deliberately omitted: there is no path-level delete IPC.
    ],
  };
}

/** Conditions for one harness link, copy, or plugin deployment. */
function deploymentConditions(deployment: Deployment, ctx: GroupContext): Condition[] {
  const out: Condition[] = [];
  const label = harnessLabelFromAgent(deployment.agent);

  if (deployment.symlink_is_broken) {
    out.push({
      level: "error",
      status: "Broken link",
      phrase: "broken link",
      plural: "broken links",
      what: "Broken link. The target is missing.",
      fix: "Relink to the folder or remove the link.",
      path: `→ ${homeRelativePath(deployment.symlink_target ?? deployment.path)}`,
      menu: [
        { label: "Relink to the folder", action: { kind: "relink", deployment } },
        { label: "Remove broken link", action: { kind: "remove-link", deployment }, danger: true },
        { label: "Reveal in Finder", action: { kind: "reveal", path: deployment.path, label } },
      ],
    });
  } else if (deployment.symlink_error) {
    out.push({
      level: "error",
      status: "Link unreadable",
      phrase: "unreadable link",
      plural: "unreadable links",
      what: `Link cannot be read: ${deployment.symlink_error}.`,
      fix: "Remove the link or fix permissions.",
      path: `→ ${homeRelativePath(deployment.path)}`,
      menu: [
        { label: "Remove link", action: { kind: "remove-link", deployment }, danger: true },
        { label: "Reveal in Finder", action: { kind: "reveal", path: deployment.path, label } },
      ],
    });
  }

  const violations = deployment.spec_violations ?? [];
  const spec = specCondition(violations, deployment);
  if (spec) out.push(spec);

  if (ctx.driftSet.has(deployment)) out.push(driftCondition(deployment, ctx));

  if (deployment.disabled) {
    out.push(offCondition(deployment));
  }

  return out.sort((a, b) => RANK[b.level] - RANK[a.level]);
}

function sharedConditions(shared: Deployment, ctx: GroupContext): Condition[] {
  const out: Condition[] = [];
  const violations = shared.spec_violations ?? [];
  const spec = specCondition(violations, shared);
  if (spec) out.push(spec);
  if (ctx.driftSet.has(shared)) out.push(driftCondition(shared, ctx));
  return out.sort((a, b) => RANK[b.level] - RANK[a.level]);
}

function topLevel(conditions: Condition[]): StatusLevel | null {
  return conditions.length ? conditions[0].level : null;
}

/** The icon/dot tooltip: what's wrong, the fix, then any child sentences, then the mono path. */
function rowTipLines(conditions: Condition[]): string[] {
  if (!conditions.length) return [];
  const [top, ...rest] = conditions;
  return [top.what, top.fix, ...rest.map((c) => c.what), top.path].filter((line): line is string =>
    Boolean(line),
  );
}

/** `rowTipLines`, as `TooltipControl`'s line shape - the mono path line (starts with "→ ") renders in `font-mono`. */
export function tipLines(conditions: Condition[]): TooltipLine[] {
  return rowTipLines(conditions).map((line) =>
    line.startsWith("→ ") ? { text: line, mono: true } : line,
  );
}

/** Any `\n`-joined tooltip body (a folder/skill rollup's `tip`, an `InvocationFile.tip`) as `TooltipControl`'s line shape - the mono path line (starts with "→ ") renders in `font-mono`. */
export function toTooltipLines(tip: string): TooltipLine[] {
  return tip
    .split("\n")
    .filter(Boolean)
    .map((line) => (line.startsWith("→ ") ? { text: line, mono: true } : line));
}

/** Groups `deployments` into scope blocks (Global folds in plugin/parked deployments, then one block per project). */
function scopeKeyOf(d: Deployment): string {
  if (d.scope === "parked") {
    const origin = d.parked_origin;
    return origin?.scope === "project" && origin.project_path ? origin.project_path : "";
  }
  return d.scope === "project" && d.project_path ? d.project_path : "";
}

function scopeLabelOf(key: string): string {
  if (key === "") return "Global";
  const basename = key.split("/").filter(Boolean).pop() ?? key;
  return `Project · ${basename}`;
}

/**
 * Builds every scope block for `skill`'s Locations card: the Universal folder
 * (when it has one), harness/copy/plugin rows, synthesized reader rows for
 * agents that read the Universal folder, or another agent's own folder, with
 * no deployment of their own, and each row's/folder's dot and tooltip.
 */
function pluginUpdatesFor(skill: InstalledSkill, deployment: Deployment) {
  const pluginId = deployment.plugin?.id;
  if (!pluginId || deployment.agent !== "Claude Code") return {};
  const pluginUpdates = skillPluginUpdateTargets(skill).filter(
    (target) => target.plugin_id === pluginId,
  );
  return pluginUpdates.length > 0 ? { pluginUpdates } : {};
}

/** The agents whose own row says how they get the skill. A plugin's skill is another skill, so its
 * agent reads a folder's one too. */
function coveredBy(rows: LocationRow[]): Set<string> {
  return new Set(rows.flatMap((r) => (r.kind === "plugin" ? [] : [r.harness])));
}

export function buildScopeGroups(skill: InstalledSkill): ScopeGroup[] {
  const byKey = new Map<string, Deployment[]>();
  for (const d of skill.deployments) {
    const key = scopeKeyOf(d);
    const list = byKey.get(key) ?? [];
    list.push(d);
    byKey.set(key, list);
  }

  const drift = copiesThatDiffer(skill);
  const driftSet = new Set(drift.drifting);
  const leftBehind = leftBehindPairs(skill);
  const liveInPair = (d: Deployment) =>
    leftBehind.some((p) => p.live === d) ? { leftBehindLive: true as const } : {};
  const keys = [...byKey.keys()].sort((a, b) =>
    a === "" ? -1 : b === "" ? 1 : a.localeCompare(b),
  );

  return keys.map((key) => {
    const all = byKey.get(key) ?? [];
    const deployments = all.filter((d) => d.scope !== "parked");
    const isGlobal = key === "";
    const sharedDeployment = deployments.find(isResolvedSharedCopy) ?? null;
    const ctx: GroupContext = { scopeKey: key, driftReference: drift.reference, driftSet };

    const shared: LocationRow | null = sharedDeployment
      ? (() => {
          const conditions = [
            ...hiddenCodeConditions(skill, sharedDeployment),
            ...sharedConditions(sharedDeployment, ctx),
          ];
          return {
            kind: "shared",
            harness: "shared",
            harnessLabel: "Universal folder",
            path: sharedDeployment.path,
            caption: "",
            conditions,
            level: topLevel(conditions),
            deployment: sharedDeployment,
            lifecycleTarget: { deployment_id: sharedDeployment.id },
            switchOn: !sharedDeployment.disabled,
            invocation: sharedDeployment.invocation ?? skill.invocation,
            ...liveInPair(sharedDeployment),
          };
        })()
      : null;

    const restDeployments = deployments.filter((d) => d !== sharedDeployment);
    const rows: LiveLocationRow[] = restDeployments.map((d) => {
      const conditions = [...hiddenCodeConditions(skill, d), ...deploymentConditions(d, ctx)];
      // A harness whose whole skills dir links to the shared root reads the
      // folder like any per-skill link.
      const readsFolder = d.is_symlink || d.shared_via_whole_dir_link;
      const kind: "plugin" | "link" | "copy" = d.plugin ? "plugin" : readsFolder ? "link" : "copy";
      const caption = d.plugin
        ? `${d.plugin.name}${d.plugin.version ? ` v${d.plugin.version}` : ""}`
        : "";
      return {
        kind,
        // SAFETY: every deployment Skill Studio scans comes from a
        // first-class agent id or the Universal folder; `d.agent` falls
        // outside `AgentId` only for a harness label `agentIdFromDeploymentLabel`
        // doesn't recognize, which the scanner never produces today.
        harness: (harnessId(d.agent) ?? d.agent) as AgentId,
        harnessLabel: harnessLabelFromAgent(d.agent),
        path: d.path,
        caption: caption || hiddenCaption(conditions),
        conditions,
        level: topLevel(conditions),
        deployment: d,
        lifecycleTarget: { deployment_id: d.id },
        switchOn: !d.disabled,
        invocation: d.invocation ?? skill.invocation,
        ...liveInPair(d),
        ...pluginUpdatesFor(skill, d),
      };
    });

    if (shared) {
      const covered = coveredBy(rows);
      const disabledReaders = new Set(sharedDeployment?.disabled_readers ?? []);
      for (const agent of AGENTS_READING_SHARED_ROOT) {
        if (covered.has(agent)) continue;
        const disabledForReader = disabledReaders.has(agent);
        const conditions: Condition[] =
          sharedDeployment != null && disabledForReader
            ? [readerOffCondition(agent, sharedDeployment)]
            : [];
        rows.push({
          kind: "reader",
          harness: agent,
          harnessLabel: agentDisplayName(agent),
          path: shared.path,
          caption: hiddenCaption(conditions),
          conditions,
          level: topLevel(conditions),
          deployment: null,
          lifecycleTarget: shared.lifecycleTarget,
          switchOn: !disabledForReader,
          invocation: null,
        });
      }
      if (isGlobal && !covered.has("claude-code") && disabledReaders.has("claude-code")) {
        const conditions = [claudeNotLinkedCondition()];
        rows.push({
          kind: "reader",
          harness: "claude-code",
          harnessLabel: "Claude Code",
          path: shared.path,
          caption: "",
          conditions,
          level: topLevel(conditions),
          deployment: null,
          lifecycleTarget: shared.lifecycleTarget,
          switchOn: false,
          invocation: null,
        });
      }
    }

    rows.push(...otherFolderReaders(restDeployments, coveredBy(rows)));

    // A harness with its own entry carries its own dot, so it never rolls
    // into the folder - only the shared row and synthesized reader rows do.
    const readers = rows.filter(isFolderReader);
    const entries: LabeledCondition[] = [
      ...(shared?.conditions.map((c) => ({ condition: c, label: "" })) ?? []),
      ...readers.flatMap((r) => r.conditions.map((c) => ({ condition: c, label: r.harnessLabel }))),
    ];
    const allOff = shared != null && !shared.switchOn;
    const { level: folderLevel, tip: folderTip } = rollup(entries, allOff);

    const parked = all.flatMap((d): ParkedLocationRow[] => {
      if (d.scope !== "parked") return [];
      const pair = leftBehind.find((p) => p.parked === d) ?? null;
      const conditions = pair
        ? [leftBehindCondition(pair)]
        : [
            ...(isStillInDotagents(d) ? [parkedStillInDotagentsCondition(d)] : []),
            parkedCondition(d),
          ];
      const originKind = d.parked_origin?.kind ?? "universal";
      const universal = originKind === "universal";
      return [
        {
          kind: "parked",
          // SAFETY: a parked origin names the Universal folder or a first-class agent id.
          harness: universal ? "shared" : (originKind as AgentId),
          harnessLabel: universal ? "Universal folder" : agentDisplayName(originKind),
          path: d.path,
          caption: "Parked",
          conditions,
          level: topLevel(conditions),
          deployment: d,
          lifecycleTarget: { deployment_id: d.id },
          switchOn: false,
          invocation: null,
          liveCopy: pair?.live ?? null,
          leftBehind: pair,
        },
      ];
    });

    return {
      label: scopeLabelOf(key),
      isGlobal,
      projectPath: key === "" ? undefined : key,
      shared,
      rows,
      parked,
      folderLevel,
      folderTip,
    };
  });
}

const isFolderReader = (row: LocationRow) => row.kind === "reader" && !row.readsFrom;

/** Rows that hang inside the folder accordion: only readers with no entry of their own. */
export function folderReaders(group: ScopeGroup): LocationRow[] {
  return group.rows.filter(isFolderReader);
}
/** Rows beside the accordion: every harness with its own filesystem entry, and the readers of one. */
export function siblingRows(group: ScopeGroup): LocationRow[] {
  return group.rows.filter((row) => !isFolderReader(row));
}

interface LabeledCondition {
  condition: Condition;
  label: string;
}

/** "1 broken link", "2 broken links", "2 errors" - the rollup's counted first line, see status-spec.md §2. */
function counted(sorted: LabeledCondition[]): string {
  const errors = sorted.filter((e) => e.condition.level === "error");
  const warnings = sorted.filter((e) => e.condition.level === "warning");
  if (!errors.length && !warnings.length) return "Off everywhere:";
  const one = (list: LabeledCondition[], word: string): string => {
    const phrases = new Set(list.map((e) => e.condition.phrase));
    if (phrases.size === 1) {
      return list.length === 1
        ? `1 ${list[0].condition.phrase}`
        : `${list.length} ${list[0].condition.plural}`;
    }
    return `${list.length} ${word}${list.length > 1 ? "s" : ""}`;
  };
  const summary =
    errors.length && warnings.length
      ? `${errors.length} error${errors.length > 1 ? "s" : ""}, ${warnings.length} warning${warnings.length > 1 ? "s" : ""}`
      : errors.length
        ? one(errors, "error")
        : one(warnings, "warning");
  return `${summary} inside:`;
}

/** Rolls `entries` up into one dot + tooltip for a folder or the whole skill - see status-spec.md §2. */
function rollup(entries: LabeledCondition[], allOff: boolean): RollupResult {
  const sorted = [...entries].sort((a, b) => RANK[b.condition.level] - RANK[a.condition.level]);
  const active = sorted.filter((e) => e.condition.level !== "off");
  if (!active.length && !allOff) return { level: null, tip: "", status: null };
  const level = active.length ? active[0].condition.level : "off";
  const head = sorted.find((e) => e.condition.headline);
  const lines: string[] = [];
  if (head) lines.push(head.condition.what, head.condition.fix ?? "");
  else lines.push(counted(sorted));
  for (const e of sorted) {
    if (e === head) continue;
    lines.push(e.label ? `${e.label}: ${e.condition.what}` : e.condition.what);
  }
  return {
    level,
    tip: lines.filter(Boolean).join("\n"),
    status: active[0]?.condition.status ?? null,
  };
}

/** The whole card's rollup, for the skill-page header/sidebar dot. Lock-only (no deployments at all) short-circuits to its own fixed condition. */
export function skillRollup(skill: InstalledSkill, groups: ScopeGroup[]): RollupResult {
  if (skill.deployments.length === 0) {
    return {
      level: "warning",
      tip: "Listed in the lock file, but no folder was found.\nInstall again or remove the entry.",
      status: null,
    };
  }
  const entries: LabeledCondition[] = groups.flatMap((g) => {
    const shared: LabeledCondition[] =
      g.shared?.conditions.map((c) => ({ condition: c, label: g.label })) ?? [];
    const rows: LabeledCondition[] = [...g.rows, ...g.parked].flatMap((r) =>
      r.conditions.map((c) => ({ condition: c, label: `${g.label} · ${r.harnessLabel}` })),
    );
    return [...shared, ...rows];
  });
  const allOff = skill.deployments.every((d) => d.scope === "parked");
  return rollup(entries, allOff);
}

/** The three invocation policies, in the order every picker (the Locations card's segmented control, the properties rail's select) shows them. */
export const INVOCATION_POLICY_OPTIONS: { value: InvocationPolicy; label: string }[] = [
  { value: "both", label: "Both" },
  { value: "user-only", label: "User only" },
  { value: "model-only", label: "Model only" },
];

/** True when any row across `groups` has drifted from its scope's canonical copy - `SkillLocationsCard`'s title link and the properties rail's Location warning glyph both key off this. */
export function scopeGroupsHaveDrift(groups: ScopeGroup[]): boolean {
  return groups.some((g) =>
    g.rows.some((r) => r.conditions.some((c) => c.status === "Copies differ")),
  );
}

/** The card title's one right-aligned action link, precedence per status-spec.md §2: compare > install-again. Update stays in the page header: here it read as updating the locations. Turning a parked copy on is its own row's "Turn on". */
export function titleLink(
  skill: InstalledSkill,
  hasDrift: boolean,
): "Compare copies" | "Install again" | null {
  if (hasDrift) return "Compare copies";
  if (skill.deployments.length === 0) return "Install again";
  return null;
}

/** `promoteToGlobal`'s result: the project folder to copy into `~/.agents/skills`, and the harnesses that need a link of their own. */
interface PromoteSource {
  path: string;
  agents: AgentId[];
}

/**
 * The offer behind the card's "Promote to global" link: a skill that lives in
 * two or more projects and nowhere global has one folder worth copying to
 * `~/.agents/skills`, from where every shared-root reader picks it up. Only
 * Claude Code needs a link of its own, so that is the only harness in
 * `agents`.
 */
export function promoteToGlobal(groups: ScopeGroup[]): PromoteSource | null {
  if (groups.some((g) => g.isGlobal)) return null;
  if (groups.length < 2) return null;
  const source = groups
    .map((g) => g.shared ?? g.rows.find((r) => r.kind === "copy"))
    .find((row) => row != null);
  if (!source) return null;
  const agents: AgentId[] = groups.some((g) => g.rows.some((r) => r.harness === "claude-code"))
    ? ["claude-code"]
    : [];
  return { path: source.path, agents };
}

/** The Invocation files of one skill, exactly as the Locations card lists them - the card and the list's bulk Invocation action both edit these. */
export function invocationFilesForSkill(skill: InstalledSkill): InvocationFile[] {
  return buildInvocationFiles(buildScopeGroups(skill));
}

/** Build Invocation rows for the Universal folder and each copy or plugin. Links share the Universal SKILL.md and do not get a row. */
export function buildInvocationFiles(groups: ScopeGroup[]): InvocationFile[] {
  const files: InvocationFile[] = [];
  for (const group of groups) {
    const shared = group.shared;
    if (shared?.deployment) {
      files.push({
        scopeLabel: group.label,
        kind: "shared",
        harness: "shared",
        name: `${group.label} folder`,
        path: shared.path,
        level: shared.level,
        tip: rowTipLines(shared.conditions).join("\n"),
        chip: null,
        invocation: shared.invocation ?? "both",
        ...fileEditability("shared", group.isGlobal, shared.deployment),
        caption: "",
        deployment: shared.deployment,
      });
    }
    for (const row of group.rows) {
      if (row.kind !== "copy" && row.kind !== "plugin") continue;
      if (!row.deployment) continue;
      const isPlugin = row.kind === "plugin";
      const codexNote =
        row.harness === "codex" && row.invocation !== "both"
          ? `openai.yaml: implicit invocation ${row.invocation === "user-only" ? "off" : "only"}`
          : "";
      files.push({
        scopeLabel: group.label,
        kind: row.kind,
        harness: row.harness,
        name: `${group.label} · ${row.harnessLabel} ${isPlugin ? "plugin" : "copy"}`,
        path: row.path,
        level: row.level,
        tip: rowTipLines(row.conditions).join("\n"),
        chip: isPlugin ? "plugin" : null,
        invocation: row.invocation ?? "both",
        ...fileEditability(row.kind, group.isGlobal, row.deployment),
        caption: codexNote,
        deployment: row.deployment,
      });
    }
  }
  return files;
}

/** The footer's single note line, from status-spec.md §5: one file explains its own value; several files explain the "All locations" control. */
export function invocationFooterNote(files: InvocationFile[], skillName: string): string {
  if (files.length > 1)
    return "All locations sets every file; a file can still differ. Symlinks follow the folder they point to.";
  if (files.length !== 1) return "";
  switch (files[0].invocation) {
    case "both":
      return `Both: you can call /${skillName} and the model can pick it.`;
    case "user-only":
      return `User only: only /${skillName} starts it.`;
    case "model-only":
      return `Model only: the model picks it; there is no /${skillName} command.`;
  }
}

/**
 * The park action behind a live copy row's switch (or its ⋯ menu when an agent setting has it off), or `null`
 * for a row core refuses to park: a plugin copy, a link, or a synthesized
 * reader. On the shared row it parks the folder for every agent that reads it.
 */
export function parkActionFor(
  row: LocationRow,
  scopeLabel: string,
  projectPath: string | null,
): LocationAction | null {
  const d = row.deployment;
  if (!d || (row.kind !== "shared" && row.kind !== "copy")) return null;
  if (d.plugin || d.is_symlink || d.symlink_is_broken || d.shared_via_whole_dir_link) return null;
  if (row.leftBehindLive) return null;
  return { kind: "park", deployment: d, scopeLabel, projectPath };
}

/**
 * The action that takes a skill out of the agent setting that hides it, or
 * `null`. A repo switch can only undo a setting for that repo.
 */
export function turnOnActionFor(
  row: LocationRow,
  projectPath: string | null,
): Extract<LocationAction, { kind: "turn-on-agent" }> | null {
  if (row.kind === "shared" || row.kind === "parked") return null;
  if (!row.conditions.some((c) => c.agentSetting)) return null;
  if (projectPath && row.harness !== "codex" && !row.conditions.some((c) => c.projectSetting))
    return null;
  return {
    kind: "turn-on-agent",
    projectPath,
    target: row.lifecycleTarget,
    agent: row.harness,
    agentLabel: row.harnessLabel,
    plugin: row.deployment?.plugin ?? null,
  };
}

/** `rowMenu`'s result: the plain entries, the danger entries (rendered after a separator), and an optional hint line. */
interface RowMenuResult {
  entries: MenuEntry[];
  danger: MenuEntry[];
  hint?: string;
}

/** A row's ⋯ menu: fixes first (highest condition first, its own first item may lead even when destructive), then the row-kind's own actions, danger items after a separator, then a hint line - see prototype.js's `rowMenu`. */
export function rowMenu(
  row: LocationRow,
  scopeLabel: string,
  projectPath: string | null = null,
  /** Harnesses that read the shared row's folder in this scope - the split dialog's defaults. */
  sharedReaders: AgentId[] = [],
): RowMenuResult {
  const plain: MenuEntry[] = [];
  const danger: MenuEntry[] = [];
  const seen = new Set<string>();
  const push = (entry: MenuEntry, lead: boolean) => {
    if (seen.has(entry.label)) return;
    seen.add(entry.label);
    (entry.danger && !lead ? danger : plain).push(entry);
  };
  row.conditions.forEach((condition, i) => {
    condition.menu.forEach((entry, j) => push(entry, i === 0 && j === 0));
  });
  const hasOff = row.conditions.some((c) => c.level === "off");
  // A copy an agent's own setting turns off has a switch for that setting, so its Park lives here.
  const park = row.switchOn ? null : parkActionFor(row, scopeLabel, projectPath);
  if (park) {
    push(
      { label: row.kind === "shared" ? "Park for every agent" : "Park this copy", action: park },
      false,
    );
  }

  if (row.kind === "shared") {
    push(
      {
        label: "Reveal in Finder",
        action: { kind: "reveal", path: row.path, label: "the Universal folder" },
      },
      false,
    );
    if (!hasOff && row.deployment?.backing.kind === "canonical") {
      push(
        {
          label: "Split into agent folders…",
          action: {
            kind: "split",
            target: row.lifecycleTarget,
            projectPath,
            readers: sharedReaders,
          },
        },
        false,
      );
    }
    push(
      {
        label: `Remove from ${scopeLabel}…`,
        action: { kind: "remove-scope", scopeLabel, projectPath },
        danger: true,
      },
      false,
    );
  } else if (row.kind === "parked") {
    push(
      {
        label: "Reveal in Finder",
        action: { kind: "reveal", path: row.path, label: "the parked copy" },
      },
      false,
    );
  } else if (row.kind === "reader") {
    const folder = row.readsFrom
      ? `the ${harnessLabelFromAgent(row.readsFrom.agent)} copy`
      : "the Universal folder";
    push(
      {
        label: `Reveal ${folder} in Finder`,
        action: { kind: "reveal", path: row.path, label: folder },
      },
      false,
    );
  } else if (row.kind === "plugin") {
    push(
      {
        label: "Reveal in Finder",
        action: { kind: "reveal", path: row.path, label: row.harnessLabel },
      },
      false,
    );
    push(
      {
        label: "Open in your editor",
        action: { kind: "open-editor", path: row.path, label: row.harnessLabel },
      },
      false,
    );
    if (row.deployment?.plugin && row.harness === "claude-code") {
      const name = row.deployment.plugin.name;
      const isDisabledByClaude = row.deployment.disabled_by === "claude-plugin-disabled";
      push(
        {
          label: isDisabledByClaude
            ? `Enable the ${name} plugin for Claude Code`
            : `Disable the ${name} plugin for Claude Code`,
          action: {
            kind: "set-plugin-enabled",
            deployment: row.deployment,
            enabled: isDisabledByClaude,
          },
        },
        false,
      );
      for (const target of row.pluginUpdates ?? []) {
        const where = target.project_path ? ` in ${homeRelativePath(target.project_path)}` : "";
        push(
          {
            label: `Update the ${name} plugin${where}`,
            action: { kind: "update-plugin", deployment: row.deployment, target },
          },
          false,
        );
      }
      push(
        {
          label: `Uninstall the ${name} plugin…`,
          action: { kind: "uninstall-plugin", deployment: row.deployment },
          danger: true,
        },
        false,
      );
    }
  } else {
    push(
      {
        label: "Reveal in Finder",
        action: { kind: "reveal", path: row.path, label: row.harnessLabel },
      },
      false,
    );
    const isBroken = row.deployment?.symlink_is_broken || row.deployment?.symlink_error != null;
    const isRootLink = row.deployment?.shared_via_whole_dir_link ?? false;
    if (isRootLink && row.deployment) {
      push(
        {
          label: "Convert to per-skill links…",
          action: {
            kind: "convert-root",
            target: row.lifecycleTarget,
            harness: row.harness,
            root: parentDirectory(row.deployment.path),
          },
        },
        false,
      );
    }
    if (
      row.kind === "link" &&
      !isBroken &&
      row.deployment?.backing.kind === "linked-to" &&
      !row.deployment.disabled
    ) {
      push(
        {
          label: "Make independent copy",
          action: { kind: "make-independent-copy", deployment: row.deployment, scopeLabel },
        },
        false,
      );
    }
    if (row.kind === "link" && !isBroken && !isRootLink && row.deployment) {
      push(
        {
          label: "Remove link",
          action: { kind: "remove-link", deployment: row.deployment },
          danger: true,
        },
        false,
      );
    }
    if (
      row.kind === "copy" &&
      row.deployment?.owner_kind === "copy" &&
      row.deployment.destination === "universal"
    ) {
      push(
        {
          label: `Remove ${row.harnessLabel} copy…`,
          action: { kind: "remove-deployment", scopeLabel, deployment: row.deployment },
          danger: true,
        },
        false,
      );
    }
  }

  let hint = row.conditions.find((c) => c.hint)?.hint;
  if (row.kind === "plugin" && row.deployment?.plugin) {
    const name = row.deployment.plugin.name;
    hint =
      row.harness === "claude-code"
        ? `Applies to every skill the ${name} plugin ships.`
        : row.harness === "codex"
          ? "Manage this plugin with /plugins inside Codex."
          : `Manage this plugin inside ${row.harnessLabel}.`;
  }

  return { entries: plain, danger, hint };
}
