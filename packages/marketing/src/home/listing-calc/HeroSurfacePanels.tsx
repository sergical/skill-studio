// ============================================================================
// Skill Studio - Interactive CLI & MCP panels for the hero surface showcase
// Recorded CLI output and selected MCP result fields from a disposable home.
// ============================================================================
import { useState } from "react";
import * as stylex from "@stylexjs/stylex";
import { ChevronDown, ChevronRight, RotateCcw } from "lucide-react";

import examples from "../../data/homepage-examples.json";
import { AgentIcon } from "../../AgentIcon";
import { siteType } from "../../SiteTheme.stylex";

export type CliCommandId = keyof typeof examples.cli;

// SAFETY: the imported JSON object has exactly the own string keys in CliCommandId.
const commandIds = Object.keys(examples.cli) as CliCommandId[];
export const CLI_COMMANDS = commandIds.map((id) => ({
  id,
  label: id,
  cmd: `npx skill-studio@latest ${examples.cli[id].command}`,
}));

const CLI_BY_ID = new Map(CLI_COMMANDS.map((cmd) => [cmd.id, cmd]));

export function HeroCliWindow({
  activeId,
  onSelectCommand,
}: {
  activeId: CliCommandId;
  onSelectCommand: (next: CliCommandId) => void;
}) {
  const [replayCount, setReplayCount] = useState(0);
  const active = CLI_BY_ID.get(activeId) ?? CLI_COMMANDS[0];

  const selectCmd = (next: CliCommandId) => {
    onSelectCommand(next);
    setReplayCount((c) => c + 1);
  };

  return (
    <div {...stylex.props(styles.window, styles.cliWindow)}>
      <div {...stylex.props(styles.titlebar)}>
        <span {...stylex.props(styles.lights)} aria-hidden="true">
          <span {...stylex.props(styles.light)} />
          <span {...stylex.props(styles.light)} />
          <span {...stylex.props(styles.light)} />
        </span>
        <span {...stylex.props(styles.titlebarText)}>Example home · recorded CLI output</span>
        <button
          type="button"
          onClick={() => setReplayCount((c) => c + 1)}
          {...stylex.props(styles.replayBtn)}
        >
          <RotateCcw size={13} aria-hidden="true" />
          <span>Replay</span>
        </button>
      </div>

      <div {...stylex.props(styles.subHeader)}>
        <div role="group" aria-label="CLI commands" {...stylex.props(styles.cmdStrip)}>
          {CLI_COMMANDS.map((cmd) => {
            const on = cmd.id === activeId;
            return (
              <button
                key={cmd.id}
                type="button"
                aria-pressed={on}
                onClick={() => selectCmd(cmd.id)}
                {...stylex.props(styles.cmdTab, on && styles.cmdTabOn)}
              >
                <span {...stylex.props(styles.cmdTabPrefix, on && styles.cmdTabPrefixOn)}>$</span>
                <span>{cmd.label}</span>
              </button>
            );
          })}
        </div>
        <span {...stylex.props(styles.metaBadge)}>
          <span {...stylex.props(styles.greenDot)} aria-hidden="true" />
          <span>exit {examples.cli[activeId].exit}</span>
        </span>
      </div>

      <div key={`${active.id}:${replayCount}`} {...stylex.props(styles.termBody)}>
        {/* Command prompt header */}
        <div {...stylex.props(styles.promptRow, styles.lineReveal)}>
          <span {...stylex.props(styles.promptPath)}>~</span>
          <span {...stylex.props(styles.promptCaret)}>❯</span>
          <span {...stylex.props(styles.promptCmd)}>{active.cmd}</span>
        </div>

        <pre tabIndex={0} aria-label="Recorded CLI output" {...stylex.props(styles.recordedOutput)}>
          {examples.cli[activeId].lines.join("\n")}
        </pre>
      </div>
    </div>
  );
}

// ============================================================================
// Redesigned MCP Server Window (modern coding-agent timeline + colored JSON)
// ============================================================================
type McpCallId = keyof typeof examples.mcp;

interface McpScenario {
  label: string;
  prompt: string;
  calls: McpCallId[];
  next?: { label: string; calls: McpCallId[] };
}

const MCP_SCENARIOS: McpScenario[] = [
  {
    label: "Park an idle skill",
    prompt: "Which skills did I use? Park release-notes and show me how to restore it.",
    calls: ["usage", "park"],
    next: { label: "Show unpark result", calls: ["unpark"] },
  },
  {
    label: "Check a listing",
    prompt: "How many characters would my Claude Code skill list need?",
    calls: ["listing"],
  },
  {
    label: "Repair a skill",
    prompt: "Check motion’s frontmatter, repair it and check it again.",
    calls: ["diagnose"],
    next: { label: "Show repair and recheck", calls: ["fix", "recheck"] },
  },
];

export function HeroMcpWindow() {
  const [scenarioIndex, setScenarioIndex] = useState(0);
  const [expandedTool, setExpandedTool] = useState<McpCallId | null>(null);
  const [showNext, setShowNext] = useState(false);
  const scenario = MCP_SCENARIOS[scenarioIndex];
  const calls =
    showNext && scenario.next ? [...scenario.calls, ...scenario.next.calls] : scenario.calls;

  return (
    <div {...stylex.props(styles.window, styles.mcpWindow)}>
      <div {...stylex.props(styles.titlebar)}>
        <div {...stylex.props(styles.mcpTitleLeft)}>
          <span {...stylex.props(styles.lights)} aria-hidden="true">
            <span {...stylex.props(styles.light)} />
            <span {...stylex.props(styles.light)} />
            <span {...stylex.props(styles.light)} />
          </span>
          <span {...stylex.props(styles.agentBadge)}>
            <AgentIcon agent="claude" size={15} />
            <span>Claude Code</span>
            <span {...stylex.props(styles.agentSep)} aria-hidden="true">
              ·
            </span>
            <span {...stylex.props(styles.agentServer)}>skill-studio MCP</span>
          </span>
        </div>
        <span {...stylex.props(styles.metaBadge)}>
          <span {...stylex.props(styles.greenDot)} aria-hidden="true" />
          <span>Recorded MCP calls</span>
        </span>
      </div>

      <div {...stylex.props(styles.subHeader)}>
        <div role="group" aria-label="Agent scenarios" {...stylex.props(styles.cmdStrip)}>
          {MCP_SCENARIOS.map((item, index) => {
            const on = index === scenarioIndex;
            return (
              <button
                key={item.label}
                type="button"
                aria-pressed={on}
                onClick={() => {
                  setScenarioIndex(index);
                  setShowNext(false);
                  setExpandedTool(null);
                }}
                {...stylex.props(styles.cmdTab, on && styles.cmdTabOn)}
              >
                <span
                  aria-hidden="true"
                  {...stylex.props(on ? styles.cmdTabPrefixOn : styles.cmdTabPrefix)}
                >
                  ›
                </span>
                <span>{item.label}</span>
              </button>
            );
          })}
        </div>
        <span {...stylex.props(styles.hintCaption)}>
          Expand a call to see fields from its result
        </span>
      </div>

      <div key={scenario.label} {...stylex.props(styles.mcpBody)}>
        {/* Prompt row */}
        <div {...stylex.props(styles.mcpPromptCard, styles.lineReveal)}>
          <span {...stylex.props(styles.mcpPromptChevron)} aria-hidden="true">
            ›
          </span>
          <span {...stylex.props(styles.mcpPromptText)}>{scenario.prompt}</span>
        </div>

        {/* Vertical tool timeline */}
        <div {...stylex.props(styles.timeline)}>
          {calls.map((id) => {
            const tool = examples.mcp[id];
            const open = expandedTool === id;
            return (
              <div key={id} {...stylex.props(styles.toolNode)}>
                <div {...stylex.props(styles.toolCard)}>
                  <button
                    type="button"
                    aria-expanded={open}
                    onClick={() => setExpandedTool(open ? null : id)}
                    {...stylex.props(styles.toolRowBtn)}
                  >
                    <span {...stylex.props(styles.toolHeadLeft)}>
                      {open ? (
                        <ChevronDown size={14} aria-hidden="true" />
                      ) : (
                        <ChevronRight size={14} aria-hidden="true" />
                      )}
                      <span {...stylex.props(styles.toolName)}>skill-studio / {tool.tool}</span>
                      <span {...stylex.props(styles.toolArgs)}>
                        {JSON.stringify(tool.arguments)}
                      </span>
                    </span>
                  </button>

                  {open ? (
                    <pre
                      tabIndex={0}
                      aria-label={`Result of ${tool.tool}`}
                      {...stylex.props(styles.recordedOutput)}
                    >
                      {JSON.stringify(tool.data, null, 2)}
                    </pre>
                  ) : null}
                </div>
              </div>
            );
          })}
        </div>

        {scenario.next && (
          <button
            type="button"
            {...stylex.props(styles.actionBtn)}
            onClick={() => {
              setExpandedTool(null);
              setShowNext(!showNext);
            }}
          >
            {showNext ? "Replay example" : scenario.next.label}
          </button>
        )}
      </div>
    </div>
  );
}

// ============================================================================
// Styles
// ============================================================================
const HOVER = "@media (hover: hover) and (pointer: fine)";
const REDUCED = "@media (prefers-reduced-motion: reduce)";
const MOBILE = "@media (max-width: 680px)";
const PRESS_EASE = "cubic-bezier(0.25, 0.46, 0.45, 0.94)";

const lineIn = stylex.keyframes({
  from: { opacity: 0, transform: "translateY(4px)" },
  to: { opacity: 1, transform: "translateY(0)" },
});

const styles = stylex.create({
  recordedOutput: {
    color: "oklch(0.86 0.02 290)",
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    fontSize: siteType.note,
    lineHeight: 1.6,
    margin: 0,
    maxHeight: 360,
    overflow: "auto",
    overflowWrap: "anywhere",
    padding: 12,
    whiteSpace: "pre-wrap",
  },
  lineReveal: {
    animationDuration: "180ms",
    animationFillMode: "both",
    animationName: { default: lineIn, [REDUCED]: "none" },
    animationTimingFunction: "cubic-bezier(0.25, 1, 0.5, 1)",
  },
  window: {
    borderRadius: 14,
    display: "flex",
    flexDirection: "column",
    marginInline: "auto",
    maxWidth: 1240,
    overflow: "hidden",
    width: "100%",
  },
  cliWindow: {
    backgroundColor: "oklch(0.125 0.014 286)",
    color: "oklch(0.93 0.01 290)",
  },
  mcpWindow: {
    backgroundColor: "oklch(0.135 0.017 290)",
    color: "oklch(0.93 0.01 290)",
  },
  titlebar: {
    alignItems: "center",
    backgroundColor: "oklch(1 0 0 / .025)",
    borderBottomColor: "oklch(1 0 0 / .08)",
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
    display: "flex",
    gap: 12,
    justifyContent: "space-between",
    minHeight: 44,
    paddingInline: 16,
  },
  lights: {
    display: "flex",
    gap: 7,
    [MOBILE]: { display: "none" },
  },
  light: {
    backgroundColor: "oklch(1 0 0 / .18)",
    borderRadius: 999,
    height: 11,
    width: 11,
  },
  titlebarText: {
    color: "oklch(0.76 0.015 290)",
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    fontSize: siteType.caption,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  replayBtn: {
    alignItems: "center",
    backgroundColor: "transparent",
    borderRadius: 7,
    borderWidth: 0,
    color: "oklch(0.78 0.02 290)",
    cursor: "pointer",
    display: "inline-flex",
    fontFamily: "inherit",
    fontSize: siteType.note,
    fontWeight: 540,
    gap: 6,
    minHeight: 32,
    paddingInline: 10,
    touchAction: "manipulation",
    transition: `background-color 140ms ease, color 140ms ease, transform 140ms ${PRESS_EASE}`,
    [HOVER]: { ":hover": { backgroundColor: "oklch(1 0 0 / .08)", color: "#fff" } },
    ":active": { transform: "scale(.97)" },
    ":focus-visible": { outline: "2px solid oklch(0.97 0 0)", outlineOffset: 1 },
  },
  subHeader: {
    alignItems: "center",
    backgroundColor: "oklch(1 0 0 / .018)",
    borderBottomColor: "oklch(1 0 0 / .07)",
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
    display: "flex",
    flexWrap: "wrap",
    gap: 10,
    justifyContent: "space-between",
    padding: "9px 16px",
  },
  cmdStrip: {
    display: "flex",
    flexWrap: "wrap",
    gap: 4,
  },
  cmdTab: {
    alignItems: "center",
    backgroundColor: "transparent",
    borderRadius: 8,
    borderWidth: 0,
    color: "oklch(0.72 0.018 290)",
    cursor: "pointer",
    display: "inline-flex",
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    fontSize: siteType.note,
    fontWeight: 540,
    gap: 6,
    minHeight: 34,
    paddingInline: 11,
    touchAction: "manipulation",
    transition: `background-color 140ms ease, color 140ms ease, transform 140ms ${PRESS_EASE}`,
    [HOVER]: { ":hover": { backgroundColor: "oklch(1 0 0 / .06)", color: "#fff" } },
    ":active": { transform: "scale(.97)" },
    ":focus-visible": { outline: "2px solid oklch(0.97 0 0)", outlineOffset: 1 },
  },
  cmdTabOn: {
    backgroundColor: "oklch(1 0 0 / .11)",
    boxShadow: "inset 0 0 0 1px oklch(1 0 0 / .14)",
    color: "#fff",
  },
  cmdTabPrefix: { color: "oklch(0.56 0.02 290)" },
  cmdTabPrefixOn: { color: "oklch(0.82 0.14 293)" },
  metaBadge: {
    alignItems: "center",
    color: "oklch(0.7 0.02 290)",
    display: "inline-flex",
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    fontSize: siteType.caption,
    fontVariantNumeric: "tabular-nums",
    gap: 7,
    whiteSpace: "nowrap",
  },
  greenDot: {
    backgroundColor: "oklch(0.75 0.17 150)",
    borderRadius: 999,
    height: 7,
    width: 7,
  },
  hintCaption: {
    color: "oklch(0.62 0.02 290)",
    fontSize: siteType.caption,
    [MOBILE]: { display: "none" },
  },

  // CLI body
  termBody: {
    display: "flex",
    flexDirection: "column",
    gap: 16,
    padding: "20px 22px 22px",
    [MOBILE]: { padding: "16px 14px 18px" },
  },
  promptRow: {
    alignItems: "center",
    display: "flex",
    flexWrap: "wrap",
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    fontSize: siteType.note,
    gap: 8,
    lineHeight: 1.5,
  },
  promptPath: { color: "oklch(0.76 0.12 293)", fontWeight: 560 },

  promptCaret: { color: "oklch(0.75 0.17 150)", fontWeight: 700 },
  promptCmd: { color: "#fff", fontWeight: 600 },
  mcpTitleLeft: { alignItems: "center", display: "flex", gap: 14, minWidth: 0 },
  agentBadge: {
    alignItems: "center",
    color: "#fff",
    display: "inline-flex",
    fontSize: siteType.note,
    fontWeight: 580,
    gap: 7,
    overflow: "hidden",
    whiteSpace: "nowrap",
  },
  agentSep: { color: "oklch(0.5 0.02 290)", [MOBILE]: { display: "none" } },
  agentServer: {
    color: "oklch(0.78 0.08 293)",
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    fontSize: siteType.caption,
    [MOBILE]: { display: "none" },
  },
  mcpBody: {
    display: "flex",
    flexDirection: "column",
    gap: 16,
    padding: "20px 22px 20px",
    [MOBILE]: { padding: "16px 14px" },
  },
  mcpPromptCard: {
    alignItems: "baseline",
    backgroundColor: "oklch(1 0 0 / .045)",
    borderColor: "oklch(1 0 0 / .09)",
    borderRadius: 11,
    borderStyle: "solid",
    borderWidth: 1,
    display: "flex",
    gap: 10,
    padding: "13px 16px",
  },
  mcpPromptChevron: {
    color: "oklch(0.78 0.14 293)",
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    fontSize: siteType.body,
    fontWeight: 700,
    lineHeight: 1,
  },
  mcpPromptText: {
    color: "#fff",
    fontSize: siteType.label,
    fontWeight: 520,
    lineHeight: 1.5,
  },
  timeline: {
    borderLeftColor: "oklch(1 0 0 / .1)",
    borderLeftStyle: "solid",
    borderLeftWidth: 1,
    display: "flex",
    flexDirection: "column",
    gap: 10,
    marginLeft: 10,
    paddingLeft: 18,
  },
  toolNode: {
    position: "relative",
  },
  toolCard: {
    backgroundColor: "oklch(0.105 0.014 288)",
    borderColor: "oklch(1 0 0 / .09)",
    borderRadius: 10,
    borderStyle: "solid",
    borderWidth: 1,
    overflow: "hidden",
  },
  toolRowBtn: {
    alignItems: "center",
    backgroundColor: "transparent",
    borderWidth: 0,
    color: "inherit",
    cursor: "pointer",
    display: "flex",
    flexWrap: "wrap",
    fontFamily: "inherit",
    gap: 10,
    justifyContent: "space-between",
    minHeight: 42,
    padding: "8px 13px",
    textAlign: "left",
    touchAction: "manipulation",
    width: "100%",
    [HOVER]: { ":hover": { backgroundColor: "oklch(1 0 0 / .04)" } },
    ":focus-visible": { outline: "2px solid oklch(0.97 0 0)", outlineOffset: -2 },
  },
  toolHeadLeft: {
    alignItems: "center",
    color: "oklch(0.82 0.13 293)",
    display: "inline-flex",
    flexWrap: "wrap",
    fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
    fontSize: siteType.note,
    fontWeight: 560,
    gap: 7,
  },
  toolName: { whiteSpace: "nowrap" },
  toolArgs: {
    backgroundColor: "oklch(1 0 0 / .06)",
    borderRadius: 5,
    color: "oklch(0.74 0.02 290)",
    fontSize: siteType.caption,
    fontWeight: 450,
    padding: "2px 7px",
  },
  actionBtn: {
    alignItems: "center",
    backgroundColor: "oklch(0.72 0.16 293 / .18)",
    borderColor: "oklch(0.72 0.16 293 / .42)",
    borderRadius: 8,
    borderStyle: "solid",
    borderWidth: 1,
    color: "oklch(0.94 0.06 293)",
    cursor: "pointer",
    display: "inline-flex",
    fontFamily: "inherit",
    fontSize: siteType.note,
    fontWeight: 580,
    gap: 7,
    minHeight: 44,
    paddingInline: 13,
    touchAction: "manipulation",
    transition: `background-color 140ms ease, border-color 140ms ease, color 140ms ease, transform 140ms ${PRESS_EASE}`,
    [HOVER]: { ":hover": { backgroundColor: "oklch(0.72 0.16 293 / .28)" } },
    ":active": {
      backgroundColor: "oklch(0.72 0.16 293 / .32)",
      transform: { default: "scale(.97)", [REDUCED]: "none" },
    },
    ":focus-visible": { outline: "2px solid currentColor", outlineOffset: 2 },
  },
});
