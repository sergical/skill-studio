// ============================================================================
// Skill Studio - First scan steps
// The desktop app's first run as three steps: pick agents, find folders, scan
// and see what the model sees. It answers "how does it know where my skills
// are" before download.
// ============================================================================
import type { ReactNode } from "react";
import * as stylex from "@stylexjs/stylex";
import { Bot, Check, FolderOpen, History, ListChecks, type LucideIcon } from "lucide-react";

import { agentDisplayName, HARNESS_CATALOG } from "@skill-studio/lib";
import { AgentLogo } from "@skill-studio/ui";

import examples from "../data/homepage-examples.json";
import { siteTokens, siteType } from "../SiteTheme.stylex";
import { homeSectionStyles, homeSpacing } from "./HomeSection.stylex";

const FOLDER_ROWS = [
  { path: "~/.claude/skills", source: "Claude Code" },
  { path: "~/.codex/skills", source: "Codex" },
  { path: "~/.agents/skills", source: "shared" },
  { path: "~/src/acme-web", source: "history" },
  { path: "~/src/acme-api", source: "history" },
  { path: "~/work/design-system", source: "history" },
] as const;

// Counts from the release listing for the calculator’s 1% example.
const listingStates: Readonly<Record<string, number>> = examples.budget.samples["1"].states;
const SCAN_ROWS = [
  { label: "skills found", value: examples.budget.skills, color: siteTokens.text },
  {
    label: "with descriptions",
    value: listingStates.described ?? 0,
    color: siteTokens.success,
  },
  {
    label: "by name only",
    value: listingStates.name_only ?? 0,
    color: siteTokens.warning,
  },
  { label: "hidden", value: listingStates.hidden ?? 0, color: siteTokens.muted },
];

interface StepProps {
  icon: LucideIcon;
  title: string;
  copy: string;
  children: ReactNode;
}

function Step({ icon: Icon, title, copy, children }: StepProps) {
  return (
    <li {...stylex.props(styles.step)}>
      <Icon size={20} aria-hidden="true" {...stylex.props(styles.compactIcon)} />
      <div {...stylex.props(styles.visual)} aria-hidden="true">
        {children}
      </div>
      <h3 {...stylex.props(homeSectionStyles.label)}>{title}</h3>
      <p {...stylex.props(styles.stepCopy)}>{copy}</p>
    </li>
  );
}

function AgentRows() {
  return (
    <ul {...stylex.props(styles.rows)}>
      {HARNESS_CATALOG.map(({ id }) => {
        const found = id !== "pi";
        return (
          <li key={id} {...stylex.props(styles.row)}>
            <span
              {...stylex.props(
                styles.checkbox,
                found && styles.checkboxOn,
                !found && styles.rowOff,
              )}
            >
              {found && <Check size={10} strokeWidth={3} />}
            </span>
            <span {...stylex.props(styles.rowIconSlot, !found && styles.rowOff)}>
              <AgentLogo agent={id} size={14} />
            </span>
            <span {...stylex.props(styles.rowLabel, !found && styles.rowLabelOff)}>
              {agentDisplayName(id)}
            </span>
            {!found && <span {...stylex.props(styles.rowNote)}>Not found</span>}
          </li>
        );
      })}
    </ul>
  );
}

function FolderRows() {
  return (
    <>
      <ul {...stylex.props(styles.rows)}>
        {FOLDER_ROWS.map((row) => (
          <li key={row.path} {...stylex.props(styles.row)}>
            {row.source === "history" ? (
              <History size={13} {...stylex.props(styles.rowIcon)} />
            ) : (
              <FolderOpen size={13} {...stylex.props(styles.rowIcon)} />
            )}
            <span {...stylex.props(styles.rowLabel, styles.mono)}>{row.path}</span>
            <span {...stylex.props(styles.rowNote)}>{row.source}</span>
          </li>
        ))}
      </ul>
      <div {...stylex.props(styles.switchRow)}>
        <span>Find my projects from agent history</span>
        <span {...stylex.props(styles.switchTrack)}>
          <span {...stylex.props(styles.switchThumb)} />
        </span>
      </div>
    </>
  );
}

function ScanRows() {
  return (
    <ul {...stylex.props(styles.rows)}>
      {SCAN_ROWS.map((row) => (
        <li key={row.label} {...stylex.props(styles.row)}>
          <span {...stylex.props(styles.dot, styles.dotColor(row.color))} />
          <span {...stylex.props(styles.scanValue)}>{row.value}</span>
          <span {...stylex.props(styles.rowLabel)}>{row.label}</span>
        </li>
      ))}
    </ul>
  );
}

export function FirstScanSteps() {
  return (
    <>
      <h2 {...stylex.props(homeSectionStyles.title, styles.header)}>How does it work?</h2>
      <ol {...stylex.props(styles.steps)}>
        <Step icon={Bot} title="Pick your agents" copy="Skill Studio finds agents on your Mac.">
          <AgentRows />
        </Step>
        <Step
          icon={FolderOpen}
          title="Find your folders"
          copy="Include shared skills and recent projects."
        >
          <FolderRows />
        </Step>
        <Step
          icon={ListChecks}
          title="Preview your list"
          copy="See which skills appear by name alone."
        >
          <ScanRows />
        </Step>
      </ol>
    </>
  );
}

const STACKED = "@media (max-width: 999px)";

const styles = stylex.create({
  header: {
    textAlign: { default: "center", [STACKED]: "start" },
    maxWidth: { default: "none", [STACKED]: 480 },
    marginInline: "auto",
    marginBottom: homeSpacing.contentGap,
  },
  steps: {
    columnGap: "clamp(24px, 3vw, 48px)",
    display: "grid",
    gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
    listStyle: "none",
    margin: 0,
    padding: 0,
    // Below 1000px the three previews would take more than a phone screen to scroll past.
    [STACKED]: { gridTemplateColumns: "1fr", rowGap: 28, maxWidth: 480, marginInline: "auto" },
  },
  // Each step shares the list's rows, so the three cards end at the same height
  // and the labels under them start on the same line.
  step: {
    display: "grid",
    gridRow: { default: "span 3", [STACKED]: "auto" },
    // Without this the column grows to fit the widest row and a narrow card
    // spills past the page edge.
    gridTemplateColumns: { default: "minmax(0, 1fr)", [STACKED]: "20px minmax(0, 1fr)" },
    columnGap: 14,
    gridTemplateRows: { default: "subgrid", [STACKED]: "auto" },
    minWidth: 0,
    rowGap: 0,
  },
  compactIcon: {
    color: siteTokens.accent,
    display: { default: "none", [STACKED]: "block" },
    gridRow: "span 2",
    marginTop: 2,
  },
  visual: {
    backgroundColor: siteTokens.surface,
    borderColor: siteTokens.border,
    borderRadius: 16,
    borderStyle: "solid",
    borderWidth: 1,
    display: { default: "flex", [STACKED]: "none" },
    flexDirection: "column",
    gap: 14,
    marginBottom: 24,
    minHeight: 278,
    padding: "clamp(20px, 2vw, 28px)",
  },
  stepCopy: {
    color: siteTokens.muted,
    fontSize: siteType.body,
    lineHeight: 1.5,
    margin: 0,
    marginTop: 4,
    maxWidth: "39ch",
    textWrap: "balance",
  },
  rows: {
    display: "grid",
    flex: 1,
    gridAutoRows: "1fr",
    borderColor: siteTokens.border,
    borderRadius: 8,
    borderStyle: "solid",
    borderWidth: 1,
    listStyle: "none",
    margin: 0,
    overflow: "hidden",
    padding: 0,
  },
  row: {
    alignItems: "center",
    borderBottomColor: siteTokens.border,
    borderBottomStyle: { default: "solid", ":last-child": "none" },
    borderBottomWidth: 1,
    display: "flex",
    fontSize: siteType.label,
    gap: 8,
    minHeight: 30,
    paddingInline: 10,
  },
  rowOff: { opacity: 0.5 },
  rowIconSlot: { display: "inline-flex", flexShrink: 0 },
  rowLabelOff: { color: siteTokens.muted },
  rowIcon: { color: siteTokens.muted, flexShrink: 0 },
  rowLabel: {
    color: siteTokens.text,
    flex: 1,
    minWidth: 0,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  mono: {
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    fontSize: siteType.caption,
  },
  rowNote: { color: siteTokens.muted, flexShrink: 0, fontSize: siteType.label },
  checkbox: {
    alignItems: "center",
    borderColor: siteTokens.border,
    borderRadius: 4,
    borderStyle: "solid",
    borderWidth: 1,
    color: siteTokens.accentText,
    display: "inline-flex",
    flexShrink: 0,
    height: 14,
    justifyContent: "center",
    width: 14,
  },
  checkboxOn: { backgroundColor: siteTokens.accent, borderColor: siteTokens.accent },
  switchRow: {
    alignItems: "center",
    color: siteTokens.text,
    display: "flex",
    fontSize: siteType.label,
    justifyContent: "space-between",
    paddingInline: 4,
  },
  switchTrack: {
    backgroundColor: siteTokens.accent,
    borderRadius: 999,
    display: "inline-flex",
    height: 16,
    justifyContent: "flex-end",
    padding: 2,
    width: 28,
  },
  switchThumb: { backgroundColor: siteTokens.accentText, borderRadius: 999, height: 12, width: 12 },
  dot: { borderRadius: 999, flexShrink: 0, height: 7, width: 7 },
  dotColor: (color: string) => ({ backgroundColor: color }),
  scanValue: {
    fontVariantNumeric: "tabular-nums",
    fontWeight: 600,
    minWidth: 22,
    textAlign: "right",
  },
});
