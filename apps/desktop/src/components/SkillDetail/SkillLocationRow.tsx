// ============================================================================
// SkillLocationRow - one harness/reader row inside a scope's drawer: an
// identity icon carrying the row's one status dot, its name and path, a
// facts-only chip, an on/off switch (off = parked; disabled for an always-on
// reader), and the ⋯ menu. An error or warning also names its status word in
// the caption column, so the state reads without the dot's colour or tooltip.
// ============================================================================

import { Link2, Puzzle } from "lucide-react";
import { HarnessIcon } from "../ui/HarnessIcon";
import { StatusIcon } from "../ui/StatusIcon";
import { SwitchControl } from "../ui/SwitchControl";
import { TooltipControl } from "../ui/TooltipControl";
import { deploymentDisplayName, homeRelativePath } from "@skill-studio/lib";
import { SkillLocationMenu } from "./SkillLocationMenu";
import {
  ROW_SWITCH_SLOT,
  RowActionSwitch,
  SkillLocationRowButtons,
} from "./SkillLocationRowButtons";
import { parkActionFor, rowMenu, tipLines, turnOnActionFor } from "./skill-location-status";
import type { LocationAction, LocationRow } from "./skill-location-status";

const STATUS_TEXT = { error: "text-error", warning: "text-warning" } as const;

/** The row's relationship caption, led by the top condition's status word when it is an error or
 * a warning, e.g. "Broken link". */
function RowCaption({ row }: { row: LocationRow }) {
  const top = row.conditions[0];
  const level = top?.level === "error" || top?.level === "warning" ? top.level : null;
  return (
    <span className="truncate text-caption text-text-tertiary">
      {level && <span className={STATUS_TEXT[level]}>{top.status}</span>}
      {level && row.caption && " · "}
      {row.caption}
    </span>
  );
}

/** The label tooltip: just the row's path, or the path plus its symlink target for a link row. */
function labelTipFor(row: LocationRow) {
  if (row.kind === "link" && row.deployment?.symlink_target) {
    return [
      { text: homeRelativePath(row.path), mono: true as const },
      { text: `→ ${homeRelativePath(row.deployment.symlink_target)}`, mono: true as const },
    ];
  }
  return [{ text: homeRelativePath(row.path), mono: true as const }];
}

/**
 * The switch slot: only a disabled, explained switch (an always-on reader, or a
 * plugin Claude Code disabled), or an empty placeholder to keep columns aligned.
 */
function LocationRowSwitch({ row, scopeLabel }: { row: LocationRow; scopeLabel: string }) {
  const isAlwaysOnReader = row.kind === "reader";
  if (isAlwaysOnReader) {
    return (
      <TooltipControl
        content={
          row.switchOn
            ? row.readsFrom
              ? `Always on while ${deploymentDisplayName(row.readsFrom.agent)} has this copy.`
              : `Always on because ${row.harnessLabel} has no per-skill switch.`
            : row.caption || `Off because this skill is disabled in the Universal folder.`
        }
      >
        <span className={ROW_SWITCH_SLOT}>
          <SwitchControl
            checked={row.switchOn}
            disabled
            onCheckedChange={() => undefined}
            ariaLabel={`${scopeLabel} · ${row.harnessLabel}`}
          />
        </span>
      </TooltipControl>
    );
  }

  const pluginDisabledByClaudeLabel =
    row.kind === "plugin" && row.deployment?.disabled_by === "claude-plugin-disabled"
      ? `Off because the ${row.deployment.plugin?.name ?? "plugin"} plugin is disabled in Claude Code.`
      : null;
  if (pluginDisabledByClaudeLabel) {
    return (
      <TooltipControl content={pluginDisabledByClaudeLabel}>
        <span className={ROW_SWITCH_SLOT}>
          <SwitchControl
            checked={false}
            disabled
            onCheckedChange={() => undefined}
            ariaLabel={`${scopeLabel} · ${row.harnessLabel} plugin`}
          />
        </span>
      </TooltipControl>
    );
  }

  return <span className="w-10 shrink-0" aria-hidden="true" />;
}

export function SkillLocationRow({
  row,
  scopeLabel,
  projectPath = null,
  turnOff = null,
  onAction,
}: {
  row: LocationRow;
  scopeLabel: string;
  /** The project this row's scope block is for, `null` for Global. */
  projectPath?: string | null;
  /** The "Turn off for <Agent>" action, set only on a row that `turnOffActionFor` lets have it. */
  turnOff?: LocationAction | null;
  onAction: (action: LocationAction) => Promise<boolean>;
}) {
  const menu = rowMenu(row, scopeLabel, projectPath);
  const hasButton = row.kind === "parked" || parkActionFor(row, scopeLabel, projectPath) !== null;
  const turnOn = turnOnActionFor(row, projectPath);
  const tip = tipLines(row.conditions);
  const labelTip = labelTipFor(row);
  // An agent can have its own copy and a plugin's copy of one skill, so the plugin's switch says so.
  const ownFiles = row.kind === "copy" ? " copy" : row.kind === "plugin" ? " plugin" : "";
  const switchKey = `${scopeLabel}|${row.harness}${row.kind === "plugin" ? `|${row.path}` : ""}`;

  return (
    <div className="grid h-9 grid-cols-[20px_minmax(0,1fr)_auto] items-center gap-3 rounded-sm px-2 hover:bg-bg-hover">
      <span aria-hidden="true" />
      <span className="grid min-w-0 grid-cols-[16px_12.5rem_minmax(0,1fr)] items-center gap-2">
        <StatusIcon
          icon={<HarnessIcon harness={row.harness} size={16} muted={row.kind === "parked"} />}
          level={row.level ?? undefined}
          tip={tip}
        />
        <TooltipControl content={labelTip}>
          <span className="w-fit max-w-full truncate text-left text-body text-text-primary">
            {row.harnessLabel}
            {row.kind === "link" && (
              <Link2
                size={12}
                className="ml-1 inline-block align-[-1px] text-text-tertiary"
                aria-label="Symlink"
              />
            )}
            {row.kind === "plugin" && (
              <Puzzle
                size={12}
                className="ml-1 inline-block align-[-1px] text-text-tertiary"
                aria-label="Plugin"
              />
            )}
          </span>
        </TooltipControl>
        <RowCaption row={row} />
      </span>
      <span className="flex shrink-0 items-center gap-1">
        {turnOn ? (
          <RowActionSwitch
            key={row.path}
            checked={false}
            ariaLabel={`${scopeLabel} · ${row.harnessLabel}${ownFiles}`}
            focusKey={switchKey}
            title={`Off in ${row.harnessLabel}'s settings. Turn on to use it there again.`}
            action={turnOn}
            onAction={onAction}
            changesAtOnce={!turnOn.projectPath || turnOn.agent === "codex"}
          />
        ) : turnOff ? (
          <RowActionSwitch
            key={row.path}
            checked
            ariaLabel={`${scopeLabel} · ${row.harnessLabel}${ownFiles}`}
            focusKey={switchKey}
            title={`On. Turn off for ${row.harnessLabel} only.`}
            action={turnOff}
            onAction={onAction}
          />
        ) : hasButton ? (
          <SkillLocationRowButtons
            row={row}
            scopeLabel={scopeLabel}
            projectPath={projectPath}
            onAction={onAction}
          />
        ) : (
          <LocationRowSwitch row={row} scopeLabel={scopeLabel} />
        )}
        <SkillLocationMenu
          entries={menu.entries}
          danger={menu.danger}
          hint={menu.hint}
          onAction={onAction}
          ariaLabel={row.harnessLabel}
        />
      </span>
    </div>
  );
}
