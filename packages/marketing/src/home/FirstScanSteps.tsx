// ============================================================================
// Skill Studio - First scan steps
// The desktop app's first run as three steps: pick agents, find folders, scan
// and see what the model sees. It answers "how does it know where my skills
// are" before download.
// ============================================================================
import type { ReactNode } from "react";
import * as stylex from "@stylexjs/stylex";
import { Check, FolderOpen, History } from "lucide-react";

import { AgentIcon, type AgentId } from "../AgentIcon";
import examples from "../data/homepage-examples.json";
import { DOCS_URL } from "../site-links";
import { siteTokens, siteType } from "../SiteTheme.stylex";
import { homeSectionStyles, homeSpacing } from "./HomeSection.stylex";
import { STATE_COLOR } from "./skill-pile-data";

// Row states and wording match apps/desktop FirstRunScreen.
const AGENT_ROWS = [
  { id: "claude", name: "Claude Code", note: null, kept: true },
  { id: "codex", name: "Codex", note: null, kept: true },
  { id: "cursor", name: "Cursor", note: "No activity yet", kept: true },
  { id: "opencode", name: "OpenCode", note: null, kept: true },
  { id: "pi", name: "pi", note: "Not found", kept: false },
  { id: "grok", name: "Grok Build", note: "Not found", kept: false },
] satisfies ReadonlyArray<{ id: AgentId; name: string; note: string | null; kept: boolean }>;

const FOLDER_ROWS = [
  { path: "~/.claude/skills", source: "Claude Code" },
  { path: "~/.codex/skills", source: "Codex" },
  { path: "~/.agents/skills", source: "shared" },
  { path: "~/src/acme-web", source: "history" },
  { path: "~/src/acme-api", source: "history" },
  { path: "~/work/design-system", source: "history" },
] as const;

// Counts from the release listing recorded for the CLI and MCP examples.
const listingStates: Readonly<Record<string, number>> = examples.listing_states;
const SCAN_ROWS = [
  { label: "skills found", value: examples.mcp.usage.data.count, color: siteTokens.text },
  {
    label: "listed with a description",
    value: listingStates.described ?? 0,
    color: STATE_COLOR.described,
  },
  {
    label: "listed by name only",
    value: listingStates.name_only ?? 0,
    color: STATE_COLOR["name-only"],
  },
  { label: "hidden from the model", value: listingStates.hidden ?? 0, color: STATE_COLOR.hidden },
];

function Step({
  number,
  title,
  copy,
  children,
}: {
  number: number;
  title: string;
  copy: string;
  children: ReactNode;
}) {
  return (
    <li {...stylex.props(styles.step)}>
      <div {...stylex.props(styles.visual)} aria-hidden="true">
        {children}
      </div>
      <span {...stylex.props(styles.stepNumber)}>Step {number}</span>
      <h3 {...stylex.props(styles.stepTitle)}>{title}</h3>
      <p {...stylex.props(styles.stepCopy)}>{copy}</p>
    </li>
  );
}

function AgentRows() {
  return (
    <ul {...stylex.props(styles.rows)}>
      {AGENT_ROWS.map((row) => (
        <li key={row.id} {...stylex.props(styles.row)}>
          <span
            {...stylex.props(
              styles.checkbox,
              row.kept && styles.checkboxOn,
              !row.kept && styles.rowOff,
            )}
          >
            {row.kept && <Check size={10} strokeWidth={3} />}
          </span>
          <span {...stylex.props(styles.rowIconSlot, !row.kept && styles.rowOff)}>
            <AgentIcon agent={row.id} size={14} />
          </span>
          <span {...stylex.props(styles.rowLabel, !row.kept && styles.rowLabelOff)}>
            {row.name}
          </span>
          {row.note && <span {...stylex.props(styles.rowNote)}>{row.note}</span>}
        </li>
      ))}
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
    <>
      <ul {...stylex.props(styles.rows)}>
        {SCAN_ROWS.map((row) => (
          <li key={row.label} {...stylex.props(styles.row)}>
            <span {...stylex.props(styles.dot, styles.dotColor(row.color))} />
            <span {...stylex.props(styles.scanValue)}>{row.value}</span>
            <span {...stylex.props(styles.rowLabel)}>{row.label}</span>
          </li>
        ))}
      </ul>
      <div {...stylex.props(styles.parkRow)}>
        <span>Park the skills you do not use</span>
        <span {...stylex.props(styles.undo)}>Undo</span>
      </div>
    </>
  );
}

export function FirstScanSteps() {
  return (
    <div {...stylex.props(homeSectionStyles.columns)}>
      <div {...stylex.props(styles.intro)}>
        <div>
          <h2 {...stylex.props(homeSectionStyles.title)}>How it works.</h2>
          <p {...stylex.props(homeSectionStyles.intro)}>
            Skill Studio looks only where agents keep skills. These examples show the agent and
            folder choices on first launch.
          </p>
        </div>
        <ul {...stylex.props(styles.promises)}>
          <li>It does not search the rest of your disk.</li>
          <li>Scanning reads agent settings and session files.</li>
          <li>Park moves a skill away from every agent. Unpark puts it back.</li>
          <li>It runs on your Mac. Free and open source.</li>
        </ul>
        <div {...stylex.props(styles.introLinks)}>
          <a href={DOCS_URL} {...stylex.props(homeSectionStyles.textLink)}>
            First-run guide <span aria-hidden="true">→</span>
          </a>
        </div>
      </div>
      <ol {...stylex.props(styles.steps)}>
        <Step
          number={1}
          title="Pick your agents."
          copy="Skill Studio finds the agents on your Mac. Keep the ones it should manage."
        >
          <AgentRows />
        </Step>
        <Step
          number={2}
          title="It finds your folders."
          copy="Global folders come from your agents. Project folders come from agent history. Add or remove any folder in Settings."
        >
          <FolderRows />
        </Step>
        <Step
          number={3}
          title="Preview the model listing."
          copy="See which descriptions are predicted to fit in Claude Code and Codex. Park the skills you do not use, and fix the broken ones."
        >
          <ScanRows />
        </Step>
      </ol>
    </div>
  );
}

const styles = stylex.create({
  intro: { display: "flex", flexDirection: "column", gap: 20 },
  promises: {
    color: siteTokens.muted,
    display: "flex",
    flexDirection: "column",
    fontSize: siteType.label,
    gap: 10,
    lineHeight: 1.5,
    listStyle: "none",
    margin: 0,
    padding: 0,
  },
  introLinks: {
    display: "flex",
    flexDirection: "column",
    alignItems: "flex-start",
    "@media (max-width: 760px)": {
      flexDirection: "row",
      flexWrap: "wrap",
      gap: "0 20px",
      marginBottom: homeSpacing.contentGap,
    },
  },
  steps: {
    display: "grid",
    gap: 16,
    gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
    listStyle: "none",
    margin: 0,
    padding: 0,
    // Three cards side by side need 271px each for their rows to fit, which
    // the page gives from 1280px. Below that they stack.
    "@media (max-width: 1279px)": { gridTemplateColumns: "1fr", rowGap: 28 },
  },
  // Each step shares the list's rows, so the three cards end at the same height
  // and the labels under them start on the same line.
  step: {
    display: "grid",
    gridRow: "span 4",
    // Without this the column grows to fit the widest row and a narrow card
    // spills past the page edge.
    gridTemplateColumns: "minmax(0, 1fr)",
    gridTemplateRows: "subgrid",
    minWidth: 0,
    rowGap: 0,
  },
  visual: {
    backgroundColor: siteTokens.surface,
    borderColor: siteTokens.border,
    borderRadius: 16,
    borderStyle: "solid",
    borderWidth: 1,
    display: "flex",
    flexDirection: "column",
    gap: 10,
    marginBottom: 18,
    minHeight: 236,
    padding: 14,
  },
  stepNumber: {
    color: siteTokens.accent,
    fontSize: siteType.caption,
    fontWeight: 620,
    marginBottom: 6,
  },
  stepTitle: {
    fontSize: siteType.body,
    fontWeight: 640,
    letterSpacing: "-.01em",
    margin: "0 0 8px",
    textWrap: "balance",
  },
  stepCopy: {
    color: siteTokens.muted,
    fontSize: siteType.label,
    lineHeight: 1.55,
    margin: 0,
    textWrap: "pretty",
  },
  rows: {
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
    fontSize: siteType.caption,
    gap: 8,
    height: 30,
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
  rowNote: { color: siteTokens.muted, flexShrink: 0, fontSize: siteType.caption },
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
    fontSize: siteType.caption,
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
    fontWeight: 640,
    minWidth: 22,
    textAlign: "right",
  },
  parkRow: {
    alignItems: "center",
    backgroundColor: siteTokens.accentSoft,
    borderRadius: 8,
    color: siteTokens.text,
    display: "flex",
    fontSize: siteType.caption,
    fontWeight: 560,
    height: 34,
    justifyContent: "space-between",
    marginTop: "auto",
    paddingInline: 12,
  },
  undo: { color: siteTokens.muted, fontWeight: 500 },
});
