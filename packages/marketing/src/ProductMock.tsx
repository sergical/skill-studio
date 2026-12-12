// ============================================================================
// Skill Studio marketing demo - interactive preview of the desktop product
// Mirrors the desktop shell (apps/desktop/src/App.tsx), the sidebar, the page
// header (PageShell), and the shared skill row (components/SkillList).
// ============================================================================

import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
} from "react";
import * as stylex from "@stylexjs/stylex";
import {
  Activity,
  BookOpen,
  Bot,
  Boxes,
  Check,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  CircleArrowDown,
  CirclePause,
  Copy,
  Folder,
  FolderGit2,
  GitFork,
  Globe,
  Layers,
  LayoutDashboard,
  LayoutGrid,
  Link2,
  Link2Off,
  List,
  ListFilter,
  Moon,
  MoreHorizontal,
  PackageOpen,
  Plus,
  Puzzle,
  RefreshCw,
  Search,
  Settings,
  Sun,
  TriangleAlert,
  X,
} from "lucide-react";

import { AgentIcon, agentLabels, type AgentId } from "./AgentIcon";
import { useCopyFlash } from "./home/useCopyFlash";
import { productDemoLightTheme, productDemoTokens as tokens } from "./ProductDemoTokens.stylex";
import type { SiteTheme } from "./SiteTheme.stylex";
import { productMockDetailBackLabel, type ProductMockRootView } from "./product-mock-navigation";

export interface ThemeToggleOrigin {
  x: number;
  y: number;
}

interface ProductMockProps {
  theme: SiteTheme;
  onToggleTheme: (origin: ThemeToggleOrigin) => void;
  initialView?: ProductMockRootView;
  xstyle?: stylex.StyleXStyles;
}

type Harness = AgentId | "universal";
type SkillLocation = "Global" | "agent-studio";
type RowState = "broken" | "warning" | "update" | "parked";
type FixLabel = "Fix" | "Compare" | "Update" | "Unpark";
type Scope = "All" | "Global" | "Project";
type InvocationPolicy = "Both" | "User only" | "Model only";
/** What the Skills page shows: everything, or the skills behind one of Home's counts. */
type SkillsFilter = "all" | "attention" | "unused" | "broken" | "warning" | "update";
type InstallMethod = "skills.sh" | "dotagents" | "Copy";

interface SkillRow {
  name: string;
  description: string;
  source: string;
  locations: readonly SkillLocation[];
  harnesses: readonly Harness[];
  claudeLink?: "linked" | "broken";
  state?: RowState;
  /** What is wrong, in Home's words and in the Skills list's words. */
  why?: string;
  note?: string;
  fix?: FixLabel;
  method?: InstallMethod;
  /** Uses in the last 30 days, by agent. */
  uses?: Partial<Record<AgentId, number>>;
  usesThisWeek?: number;
  lastUsed?: string;
  /** Added in this demo, so no uses say nothing yet. */
  isNew?: boolean;
  /** The smallest Claude Code budget, in percent, at which its list keeps the description. */
  fitsAt?: number;
  listTokens: number;
  fullTokens: string;
}

interface DetailState {
  skill: SkillRow;
  from: ProductMockRootView;
}

const skills: readonly SkillRow[] = [
  {
    name: "motion",
    description: "Animate React interfaces with Motion.",
    source: "emilkowalski/skills",
    locations: ["Global"],
    harnesses: ["universal", "claude"],
    claudeLink: "broken",
    state: "broken",
    why: "Link points nowhere · Claude Code",
    note: "1 broken link · Claude Code",
    uses: { codex: 4 },
    lastUsed: "6d ago",
    listTokens: 11,
    fullTokens: "1.4k",
  },
  {
    name: "prepare-videos",
    description: "Prepare product videos for upload.",
    source: "sergical/skills",
    locations: ["Global"],
    harnesses: ["universal"],
    state: "broken",
    why: "No description an agent can read",
    note: "SKILL.md has no description in its frontmatter",
    fix: "Fix",
    listTokens: 6,
    fullTokens: "980",
  },
  {
    name: "tailwind",
    description: "Write Tailwind CSS 4 utility classes.",
    source: "tailwindlabs/skills",
    locations: ["Global", "agent-studio"],
    harnesses: ["universal", "claude"],
    claudeLink: "broken",
    state: "broken",
    why: "Link points nowhere · agent-studio · Claude Code",
    note: "1 broken link · Claude Code",
    uses: { opencode: 3, cursor: 3 },
    lastUsed: "9d ago",
    listTokens: 8,
    fullTokens: "2.1k",
  },
  {
    name: "commit",
    description: "Create commits that follow repository conventions.",
    source: "sergical/skills",
    locations: ["Global", "agent-studio"],
    harnesses: ["universal", "claude"],
    claudeLink: "linked",
    state: "warning",
    why: "2 copies differ",
    note: "2 copies differ · agent-studio",
    fix: "Compare",
    uses: { claude: 98, codex: 21, cursor: 8 },
    usesThisWeek: 26,
    lastUsed: "1h ago",
    fitsAt: 0.2,
    listTokens: 18,
    fullTokens: "1.1k",
  },
  {
    name: "add-customer-story",
    description: "Add a customer story page to the site.",
    source: "sergical/skills",
    locations: ["Global"],
    harnesses: ["universal", "claude"],
    state: "warning",
    why: "Copy differs · Claude Code",
    note: "1 copy differs · Claude Code",
    fix: "Compare",
    fitsAt: 1.8,
    listTokens: 14,
    fullTokens: "1.7k",
  },
  {
    name: "code-simplifier",
    description: "Simplify code without changing what it does.",
    source: "anthropics/skills",
    locations: ["Global"],
    harnesses: ["universal", "claude"],
    state: "warning",
    why: "Copy differs · Claude Code",
    note: "1 copy differs · Claude Code",
    fix: "Compare",
    uses: { codex: 5 },
    lastUsed: "4d ago",
    fitsAt: 0.9,
    listTokens: 10,
    fullTokens: "890",
  },
  {
    name: "agent-browser",
    description: "Automate a browser from the terminal.",
    source: "vercel-labs/agent-browser",
    locations: ["Global"],
    harnesses: ["universal", "claude"],
    claudeLink: "linked",
    state: "update",
    why: "New version available",
    fix: "Update",
    uses: { claude: 20, codex: 9, grok: 6 },
    usesThisWeek: 9,
    lastUsed: "just now",
    fitsAt: 1.2,
    listTokens: 18,
    fullTokens: "2.4k",
  },
  {
    name: "docker-multistage",
    description: "Convert a Dockerfile to a leaner multi-stage build.",
    source: "docker/buildx",
    locations: ["Global"],
    harnesses: ["universal", "claude"],
    claudeLink: "linked",
    state: "update",
    why: "New version available",
    fix: "Update",
    fitsAt: 1.5,
    listTokens: 9,
    fullTokens: "560",
  },
  {
    name: "backport-pr",
    description: "Backport a merged PR to a maintenance branch.",
    source: "getsentry/skills",
    locations: ["Global"],
    harnesses: ["universal", "claude"],
    claudeLink: "linked",
    fitsAt: 2.4,
    listTokens: 12,
    fullTokens: "2.7k",
  },
  {
    name: "cmux",
    description: "Manage cmux workspaces, panes, and terminals.",
    source: "manaflow-ai/cmux",
    locations: ["Global"],
    harnesses: ["universal", "claude"],
    claudeLink: "linked",
    uses: { claude: 9 },
    usesThisWeek: 5,
    lastUsed: "5h ago",
    fitsAt: 0.6,
    listTokens: 9,
    fullTokens: "1.3k",
  },
  {
    name: "code-review",
    description: "Review changes against standards and the spec.",
    source: "getsentry/skills",
    locations: ["Global"],
    harnesses: ["universal", "claude"],
    claudeLink: "linked",
    uses: { claude: 64, codex: 14, opencode: 6 },
    usesThisWeek: 17,
    lastUsed: "2h ago",
    fitsAt: 0.3,
    listTokens: 18,
    fullTokens: "1.5k",
  },
  {
    name: "design-vocabulary",
    description: "Precise language for interface and product design.",
    source: "emilkowalski/skills",
    locations: ["Global"],
    harnesses: ["universal", "claude"],
    claudeLink: "linked",
    uses: { claude: 14, opencode: 8 },
    usesThisWeek: 7,
    lastUsed: "1d ago",
    fitsAt: 0.4,
    listTokens: 11,
    fullTokens: "1.5k",
  },
  {
    name: "new-branch",
    description: "Create a branch from the latest default branch.",
    source: "sergical/skills",
    locations: ["agent-studio"],
    harnesses: ["claude"],
    listTokens: 7,
    fullTokens: "792",
  },
  {
    name: "sentry-cli",
    description: "Query Sentry issues and releases from the terminal.",
    source: "getsentry/cli",
    locations: ["Global"],
    harnesses: ["universal", "claude"],
    claudeLink: "linked",
    uses: { claude: 12, codex: 6 },
    usesThisWeek: 6,
    lastUsed: "12h ago",
    fitsAt: 0.5,
    listTokens: 9,
    fullTokens: "1.2k",
  },
  {
    name: "technical-writing",
    description: "Layered standards for clear technical writing.",
    source: "pstack/skills",
    locations: ["agent-studio"],
    harnesses: ["universal", "claude"],
    claudeLink: "linked",
    listTokens: 10,
    fullTokens: "2.7k",
  },
];

const initialParked: readonly SkillRow[] = [
  {
    name: "tailwind-v3",
    description: "Tailwind CSS 3 class reference.",
    source: "tailwindlabs/skills",
    locations: ["Global"],
    harnesses: ["universal"],
    state: "parked",
    note: "Parked 3 days ago",
    fix: "Unpark",
    listTokens: 9,
    fullTokens: "1.9k",
  },
  {
    name: "jira-sync",
    description: "Sync pull requests with Jira tickets.",
    source: "sergical/skills",
    locations: ["agent-studio"],
    harnesses: ["claude"],
    state: "parked",
    note: "Parked 2 weeks ago",
    fix: "Unpark",
    listTokens: 13,
    fullTokens: "1.1k",
  },
  {
    name: "old-release-notes",
    description: "Draft release notes from merged PRs.",
    source: "sergical/skills",
    locations: ["Global"],
    harnesses: ["universal", "claude"],
    state: "parked",
    note: "Parked last month",
    fix: "Unpark",
    listTokens: 8,
    fullTokens: "640",
  },
];

const SKILL_TOTAL = skills.length;

function skillNamed(name: string): SkillRow {
  return (
    skills.find((skill) => skill.name === name) ?? {
      name,
      description: "Reusable instructions for a repeated task.",
      source: "sergical/skills",
      locations: ["Global"],
      harnesses: ["universal", "claude"],
      claudeLink: "linked",
      listTokens: 10,
      fullTokens: "1.2k",
    }
  );
}

// Every count in the preview comes from the rows above, so the pages agree with each other.
const AGENTS = [
  "claude",
  "codex",
  "opencode",
  "pi",
  "cursor",
  "grok",
] as const satisfies readonly AgentId[];

const READS_UNIVERSAL: readonly Harness[] = ["codex", "opencode", "pi", "cursor", "grok"];

/** The agents that read a copy of `skill`, in the app's order. */
const agentsOf = (skill: SkillRow) =>
  AGENTS.filter(
    (agent) =>
      skill.harnesses.includes(agent) ||
      (skill.harnesses.includes("universal") && READS_UNIVERSAL.includes(agent)),
  );

const usesBy = (skill: SkillRow, agent: AgentId) => skill.uses?.[agent] ?? 0;
const usesOf = (skill: SkillRow) => AGENTS.reduce((sum, agent) => sum + usesBy(skill, agent), 0);
const total = (counts: readonly number[]) => counts.reduce((sum, count) => sum + count, 0);
const plural = (count: number, one: string) => `${count} ${count === 1 ? one : `${one}s`}`;

/** The global skills `agent` finds. A broken link hides the skill from the agent that links it. */
const seenBy = (rows: readonly SkillRow[], agent: AgentId) =>
  rows.filter(
    (skill) =>
      skill.locations.includes("Global") &&
      agentsOf(skill).includes(agent) &&
      !(agent === "claude" && skill.claudeLink === "broken"),
  );

/** Claude Code's skill list budget, in percent of its context window. */
const BUDGET_PERCENT = 1;
const BUDGET_CHARACTERS_PER_PERCENT = 8000;
const fits = (skill: SkillRow, percent = BUDGET_PERCENT) => (skill.fitsAt ?? 0) <= percent;
/** The skills that do not fit Claude Code's skill list, which shows only their names. */
const nameOnlyIn = (rows: readonly SkillRow[]) =>
  seenBy(rows, "claude")
    .filter((skill) => !fits(skill))
    .sort((a, b) => usesBy(a, "claude") - usesBy(b, "claude"));

const inState = (rows: readonly SkillRow[], state: RowState) =>
  rows.filter((skill) => skill.state === state);
const unusedIn = (rows: readonly SkillRow[]) => rows.filter((skill) => usesOf(skill) === 0);

const namesOf = (rows: readonly SkillRow[]) => rows.map((skill) => skill.name).join(", ");

/** `line`, only when some skills need it. */
const only = (rows: readonly SkillRow[], line: string) => (rows.length > 0 ? [line] : []);

/** Home's prompt: one line for each thing that needs the user. Matches the app's home-asks. */
function homePromptLines(rows: readonly SkillRow[]): string[] {
  const broken = inState(rows, "broken");
  const warnings = inState(rows, "warning");
  const updates = inState(rows, "update");
  const cut = nameOnlyIn(rows);
  const unused = unusedIn(rows);
  return [
    ...only(broken, `Fix the ${plural(broken.length, "broken skill")}: ${namesOf(broken)}.`),
    ...only(
      warnings,
      `Check the ${plural(warnings.length, "skill")} with warnings and fix what you can: ${namesOf(warnings)}.`,
    ),
    ...only(
      updates,
      `Show me what changed in the ${plural(updates.length, "skill")} with updates, then update the ones I approve: ${namesOf(updates)}.`,
    ),
    ...only(
      cut,
      `Make room in Claude Code's skill list. It lists ${plural(cut.length, "skill")} by name only: ${namesOf(cut)}. Suggest which skills I use least to park.`,
    ),
    ...only(
      unused,
      `Park the ${plural(unused.length, "skill")} I have not used in 30 days, after I confirm the list: ${namesOf(unused)}.`,
    ),
  ];
}

interface Advice {
  label: string;
  why: string;
}

/** The advice on a skill's page: the part of usage_compare.rs's rules these skills reach. */
function adviceFor(skill: SkillRow): Advice {
  const uses = usesOf(skill);
  const listed = seenBy([skill], "claude").length > 0;
  const claudeUses = usesBy(skill, "claude");
  if (skill.isNew)
    return { label: "Not enough evidence", why: "No uses, but it is only 0 days old here." };
  if (uses === 0 && listed && !fits(skill))
    return {
      label: "Not enough evidence",
      why: "No uses, but Claude Code cuts its description short.",
    };
  if (uses === 0)
    return { label: "Park", why: "No agent used it in 30 days, and no skill points to it." };
  if (listed && claudeUses === 0)
    return {
      label: "Turn off for Claude Code",
      why: `Claude Code shows it in full and never used it; other agents used it ${uses} times.`,
    };
  return { label: "Keep", why: `Used ${uses} times in 30 days.` };
}

const homeGroups = [
  { state: "broken", label: "Broken" },
  { state: "warning", label: "Warnings" },
  { state: "update", label: "Updates" },
] as const;

const pluginGroups = [
  {
    name: "codex",
    version: "1.0.6",
    agent: "codex",
    skills: [
      ["codex-cli-runtime", "Call the Codex companion runtime.", "640"],
      ["codex-result-handling", "Present Codex helper output clearly.", "410"],
      ["gpt-5-4-prompting", "Compose focused coding and review prompts.", "1.2k"],
    ],
  },
  {
    name: "figma",
    version: "2.1.7",
    agent: "claude",
    skills: [
      ["figma-code-connect", "Map Figma components to code snippets.", "2.3k"],
      ["figma-create-design-system-rules", "Generate project design-system rules.", "1.8k"],
      ["figma-generate-design", "Translate application views into Figma.", "3.1k"],
    ],
  },
] satisfies ReadonlyArray<{
  name: string;
  version: string;
  agent: AgentId;
  skills: ReadonlyArray<readonly [string, string, string]>;
}>;

const navItems: ReadonlyArray<{
  id: ProductMockRootView;
  label: string;
  Icon: typeof LayoutDashboard;
  count?: number;
}> = [
  { id: "home", label: "Home", Icon: LayoutDashboard },
  { id: "skills", label: "Skills", Icon: Layers, count: SKILL_TOTAL },
  { id: "plugins", label: "Plugins", Icon: Puzzle, count: pluginGroups.length },
  { id: "packs", label: "Packs", Icon: Boxes },
  { id: "agents", label: "Agents", Icon: Bot },
  { id: "activity", label: "Activity", Icon: Activity },
];

const viewEnter = stylex.keyframes({
  from: { opacity: 0.35, transform: "translateX(7px)" },
  to: { opacity: 1, transform: "translateX(0)" },
});

function toggleThemeFromButton(
  event: MouseEvent<HTMLButtonElement>,
  onToggleTheme: (origin: ThemeToggleOrigin) => void,
) {
  const bounds = event.currentTarget.getBoundingClientRect();
  onToggleTheme({ x: bounds.left + bounds.width / 2, y: bounds.top + bounds.height / 2 });
}

function Sidebar({
  activeView,
  parkedCount,
  onNavigate,
  onAddSkill,
  theme,
  onToggleTheme,
}: {
  activeView: ProductMockRootView;
  parkedCount: number;
  onNavigate: (view: ProductMockRootView) => void;
  onAddSkill: () => void;
  theme: SiteTheme;
  onToggleTheme: (origin: ThemeToggleOrigin) => void;
}) {
  const navButton = ({ id, label, Icon, count }: (typeof navItems)[number]) => (
    <button
      key={id}
      type="button"
      aria-label={label}
      aria-current={activeView === id ? "page" : undefined}
      onClick={() => onNavigate(id)}
      {...stylex.props(styles.navItem, activeView === id && styles.navItemActive)}
    >
      <Icon aria-hidden="true" size={14} {...stylex.props(styles.navIcon)} />
      <span {...stylex.props(activeView !== id && styles.navLabelCollapsible)}>{label}</span>
      {count !== undefined && <small {...stylex.props(styles.navCount)}>{count}</small>}
    </button>
  );
  return (
    <aside {...stylex.props(styles.sidebar)}>
      <div {...stylex.props(styles.dragStrip)}>
        <span {...stylex.props(styles.traffic)} aria-hidden="true">
          <i {...stylex.props(styles.trafficDot)} />
          <i {...stylex.props(styles.trafficDot)} />
          <i {...stylex.props(styles.trafficDot)} />
        </span>
      </div>
      <div {...stylex.props(styles.sidebarTitleRow)}>
        <span {...stylex.props(styles.sidebarTitle)}>Skill Studio</span>
        <span {...stylex.props(styles.sidebarTitleActions)}>
          <button
            type="button"
            aria-label="Search skills"
            onClick={() => onNavigate("skills")}
            {...stylex.props(styles.iconButton)}
          >
            <Search aria-hidden="true" size={14} />
          </button>
          <button
            type="button"
            aria-label="Add skill"
            onClick={onAddSkill}
            {...stylex.props(styles.iconButton)}
          >
            <Plus aria-hidden="true" size={14} />
          </button>
        </span>
      </div>
      <nav {...stylex.props(styles.productNav)} aria-label="Product navigation">
        {navItems.map(navButton)}
        {parkedCount > 0 && (
          <span {...stylex.props(styles.navGap)}>
            {navButton({ id: "parked", label: "Parked", Icon: PackageOpen, count: parkedCount })}
          </span>
        )}
      </nav>
      <div {...stylex.props(styles.sidebarFooter)}>
        <button type="button" {...stylex.props(styles.syncButton)}>
          <RefreshCw aria-hidden="true" size={13} />
          Sync
        </button>
        <span {...stylex.props(styles.footerActions)}>
          <button
            type="button"
            aria-label="Learn"
            {...stylex.props(styles.iconButton, styles.footerOnlyDesktop)}
          >
            <BookOpen aria-hidden="true" size={13} />
          </button>
          <button
            type="button"
            aria-label="Settings"
            {...stylex.props(styles.iconButton, styles.footerOnlyDesktop)}
          >
            <Settings aria-hidden="true" size={13} />
          </button>
          <button
            type="button"
            aria-label={`Switch to ${theme === "dark" ? "light" : "dark"} theme`}
            onClick={(event) => toggleThemeFromButton(event, onToggleTheme)}
            {...stylex.props(styles.iconButton, styles.themeButton)}
          >
            {theme === "dark" ? (
              <Moon aria-hidden="true" size={13} />
            ) : (
              <Sun aria-hidden="true" size={13} />
            )}
          </button>
        </span>
      </div>
    </aside>
  );
}

function PageHeader({
  title,
  parent,
  onParent,
  subtitle,
  actions,
}: {
  title: string;
  parent?: string;
  onParent?: () => void;
  subtitle?: string;
  actions?: ReactNode;
}) {
  return (
    <header {...stylex.props(styles.pageHeader)}>
      <h2 {...stylex.props(styles.crumbs)}>
        {parent && (
          <>
            <button type="button" onClick={onParent} {...stylex.props(styles.crumbParent)}>
              {parent}
            </button>
            <ChevronRight aria-hidden="true" size={12} {...stylex.props(styles.crumbChevron)} />
          </>
        )}
        <span {...stylex.props(styles.crumbTitle)}>{title}</span>
      </h2>
      {subtitle && <span {...stylex.props(styles.crumbSubtitle)}>· {subtitle}</span>}
      {actions && <div {...stylex.props(styles.headerActions)}>{actions}</div>}
    </header>
  );
}

function StateGlyph({ state }: { state?: RowState }) {
  switch (state) {
    case "broken":
      return <CircleAlert aria-label="Broken" size={14} {...stylex.props(styles.danger)} />;
    case "warning":
      return <TriangleAlert aria-label="Warning" size={14} {...stylex.props(styles.warning)} />;
    case "update":
      return (
        <CircleArrowDown aria-label="Update available" size={14} {...stylex.props(styles.accent)} />
      );
    case "parked":
      return <CirclePause aria-label="Parked" size={14} {...stylex.props(styles.faint)} />;
    case undefined:
      return <span />;
  }
}

/** An agent's icon and name. The name says what the icon shows, so the icon stays silent. */
function AgentName({ agent }: { agent: AgentId }) {
  return (
    <span {...stylex.props(styles.agentName)}>
      <span aria-hidden="true" {...stylex.props(styles.agentMark)}>
        <AgentIcon agent={agent} size={14} />
      </span>
      {agentLabels[agent]}
    </span>
  );
}

function LocationCell({ locations }: { locations: readonly SkillLocation[] }) {
  const project = locations.find((location) => location !== "Global");
  return (
    <span {...stylex.props(styles.locationCell)}>
      {locations.includes("Global") && (
        <Globe aria-label="Global" size={13} {...stylex.props(styles.faint, styles.fixed)} />
      )}
      {project && (
        <span {...stylex.props(styles.locationChip)}>
          <FolderGit2 aria-hidden="true" size={13} {...stylex.props(styles.faint, styles.fixed)} />
          <span {...stylex.props(styles.truncate)}>{project}</span>
        </span>
      )}
    </span>
  );
}

const MAX_DISCS = 5;

function HarnessDiscs({
  agents,
  claudeLink,
}: {
  agents: readonly AgentId[];
  claudeLink?: SkillRow["claudeLink"];
}) {
  const shown = agents.slice(0, MAX_DISCS);
  const overflow = agents.length - shown.length;
  return (
    <span {...stylex.props(styles.discs)}>
      {shown.map((agent, index) => (
        <span key={agent} {...stylex.props(styles.disc, index > 0 && styles.discOverlap)}>
          <AgentIcon agent={agent} size={11} />
          {agent === "claude" && claudeLink && (
            <span {...stylex.props(styles.discBadge)}>
              {claudeLink === "broken" ? (
                <Link2Off aria-label="Broken link" size={7} {...stylex.props(styles.danger)} />
              ) : (
                <Link2 aria-label="Linked" size={7} {...stylex.props(styles.muted)} />
              )}
            </span>
          )}
        </span>
      ))}
      {overflow > 0 && <span {...stylex.props(styles.discOverflow)}>+{overflow}</span>}
    </span>
  );
}

function SkillListRow({
  skill,
  onOpen,
  onFix,
}: {
  skill: SkillRow;
  onOpen: () => void;
  onFix: () => void;
}) {
  const uses = usesOf(skill);
  return (
    <div {...stylex.props(styles.row)}>
      <span {...stylex.props(styles.rowSlot)}>
        <StateGlyph state={skill.state} />
      </span>
      <button type="button" onClick={onOpen} {...stylex.props(styles.rowName)}>
        <span {...stylex.props(styles.truncate)}>{skill.name}</span>
      </button>
      <LocationCell locations={skill.locations} />
      <span {...stylex.props(styles.hideBelowNarrow)}>
        <HarnessDiscs agents={agentsOf(skill)} claudeLink={skill.claudeLink} />
      </span>
      <span {...stylex.props(styles.noteCell)}>
        <span {...stylex.props(styles.noteText)}>{skill.note}</span>
        {uses > 0 && <span {...stylex.props(styles.rowUses)}>{plural(uses, "use")}</span>}
      </span>
      <span {...stylex.props(styles.fixCell)}>
        {skill.fix && (
          <button type="button" onClick={onFix} {...stylex.props(styles.fixButton)}>
            {skill.fix}
          </button>
        )}
      </span>
    </div>
  );
}

interface GroupAction {
  label: string;
  onClick: () => void;
}

function GroupHead({
  label,
  count,
  open,
  onToggle,
  action,
}: {
  label: string;
  count: number;
  open: boolean;
  onToggle: () => void;
  action?: GroupAction;
}) {
  return (
    <div {...stylex.props(styles.groupHead)}>
      <button
        type="button"
        aria-expanded={open}
        onClick={onToggle}
        {...stylex.props(styles.groupToggle)}
      >
        <ChevronDown
          aria-hidden="true"
          size={14}
          {...stylex.props(styles.groupChevron, !open && styles.groupChevronClosed)}
        />
        {label}
        <span {...stylex.props(styles.groupCount)}>{count}</span>
      </button>
      {action && (
        <button type="button" onClick={action.onClick} {...stylex.props(styles.groupAction)}>
          {action.label}
        </button>
      )}
    </div>
  );
}

function SkillGroup({
  label,
  rows,
  action,
  onOpenSkill,
  onFix,
}: {
  label: string;
  rows: readonly SkillRow[];
  action?: GroupAction;
  onOpenSkill: (skill: SkillRow) => void;
  onFix: (skill: SkillRow) => void;
}) {
  const [open, setOpen] = useState(true);
  return (
    <section {...stylex.props(styles.group)}>
      <GroupHead
        label={label}
        count={rows.length}
        open={open}
        onToggle={() => setOpen(!open)}
        action={action}
      />
      {open &&
        rows.map((skill) => (
          <SkillListRow
            key={skill.name}
            skill={skill}
            onOpen={() => onOpenSkill(skill)}
            onFix={() => onFix(skill)}
          />
        ))}
    </section>
  );
}

const NEED_ROWS = 6;

function HomeNeeds({
  rows,
  onOpenSkill,
  onShowSkills,
}: {
  rows: readonly SkillRow[];
  onOpenSkill: (skill: SkillRow) => void;
  onShowSkills: (show: SkillsFilter) => void;
}) {
  const { copied, copy } = useCopyFlash();
  const [promptOpen, setPromptOpen] = useState(false);
  const counts = [
    { show: "broken", word: "broken", count: inState(rows, "broken").length },
    { show: "warning", word: "warnings", count: inState(rows, "warning").length },
    { show: "update", word: "updates", count: inState(rows, "update").length },
    { show: "unused", word: "unused", count: unusedIn(rows).length },
  ] satisfies ReadonlyArray<{ show: SkillsFilter; word: string; count: number }>;
  const needs = homeGroups.flatMap((group) => inState(rows, group.state));
  const more = needs.length - NEED_ROWS;
  const lines = homePromptLines(rows);
  return (
    <section aria-label="Needs attention" {...stylex.props(styles.homeCard)}>
      <div {...stylex.props(styles.homeCardTop)}>
        <div {...stylex.props(styles.homeCounts)}>
          {counts
            .filter(({ count }) => count > 0)
            .map(({ show, word, count }) => (
              <button
                key={show}
                type="button"
                onClick={() => onShowSkills(show)}
                {...stylex.props(styles.homeCount)}
              >
                <b
                  {...stylex.props(
                    styles.homeCountValue,
                    show === "broken" && styles.danger,
                    show === "warning" && styles.warning,
                  )}
                >
                  {count}
                </b>{" "}
                {word}
              </button>
            ))}
        </div>
        <span {...stylex.props(styles.splitButton)}>
          <button
            type="button"
            aria-label="Copy prompt for your agent"
            onClick={() =>
              copy([PROMPT_OPENING, ...lines.map((line) => `- ${line}`), PROMPT_CLOSING].join("\n"))
            }
            {...stylex.props(styles.solidButton, styles.splitMain)}
          >
            {copied ? (
              <Check aria-hidden="true" size={13} />
            ) : (
              <Copy aria-hidden="true" size={13} />
            )}
            <span aria-live="polite">{copied ? "Copied" : "Copy prompt"}</span>
          </button>
          <button
            type="button"
            aria-label="Show the prompt"
            aria-expanded={promptOpen}
            onClick={() => setPromptOpen(!promptOpen)}
            {...stylex.props(styles.solidButton, styles.splitMenu)}
          >
            <ChevronDown aria-hidden="true" size={13} />
          </button>
        </span>
      </div>
      {promptOpen && (
        <div {...stylex.props(styles.homePrompt)}>
          <p {...stylex.props(styles.homePromptLine)}>{PROMPT_OPENING}</p>
          {lines.map((line) => (
            <p key={line} {...stylex.props(styles.homePromptLine)}>
              - {line}
            </p>
          ))}
          <p {...stylex.props(styles.homePromptLine)}>{PROMPT_CLOSING}</p>
        </div>
      )}
      <div {...stylex.props(styles.homeNeeds)}>
        {needs.slice(0, NEED_ROWS).map((skill) => (
          <button
            key={skill.name}
            type="button"
            onClick={() => onOpenSkill(skill)}
            {...stylex.props(styles.homeNeed)}
          >
            <StateGlyph state={skill.state} />
            <span {...stylex.props(styles.truncate)}>{skill.name}</span>
            <span {...stylex.props(styles.truncate, styles.homeNeedWhy)}>{skill.why}</span>
          </button>
        ))}
      </div>
      <div {...stylex.props(styles.homeCardFoot)}>
        {more > 0 ? (
          <button
            type="button"
            onClick={() => onShowSkills("attention")}
            {...stylex.props(styles.quietButton)}
          >
            {more} more
            <ChevronRight aria-hidden="true" size={12} />
          </button>
        ) : (
          <span />
        )}
        <span {...stylex.props(styles.homeCheck)}>
          <span {...stylex.props(styles.hideBelowNarrow)}>Checked just now</span>
          <button type="button" {...stylex.props(styles.quietButton)}>
            <RefreshCw aria-hidden="true" size={12} />
            Check for updates
          </button>
        </span>
      </div>
    </section>
  );
}

const PROMPT_OPENING = "Use the Skill Studio MCP tools to sort out my skills:";
const PROMPT_CLOSING = "Tell me what you changed.";

// Saturday to today, a Friday. The sum is the sum of `usesThisWeek` over the skills.
const weekDays = [
  { letter: "S", uses: 4 },
  { letter: "S", uses: 3 },
  { letter: "M", uses: 14 },
  { letter: "T", uses: 15 },
  { letter: "W", uses: 12 },
  { letter: "T", uses: 13 },
  { letter: "F", uses: 9 },
] as const;
const weekByAgent = {
  claude: 52,
  codex: 12,
  opencode: 3,
  pi: 0,
  cursor: 2,
  grok: 1,
} satisfies Record<AgentId, number>;

function UseBar({ share, soft }: { share: number; soft?: boolean }) {
  return (
    <span aria-hidden="true" {...stylex.props(styles.barTrack, soft && styles.barTrackClear)}>
      <i
        {...stylex.props(styles.barFill, soft && styles.barFillSoft)}
        style={{ width: `${Math.max(2, share * 100)}%` }}
      />
    </span>
  );
}

function HomeWeek({
  rows,
  onOpenSkill,
  onShowActivity,
}: {
  rows: readonly SkillRow[];
  onOpenSkill: (skill: SkillRow) => void;
  onShowActivity: () => void;
}) {
  const used = rows
    .filter((skill) => skill.usesThisWeek)
    .sort((a, b) => (b.usesThisWeek ?? 0) - (a.usesThisWeek ?? 0));
  const most = used[0]?.usesThisWeek ?? 1;
  const busiest = Math.max(...weekDays.map((day) => day.uses));
  return (
    <section aria-label="This week" {...stylex.props(styles.homeSection)}>
      <h3 {...stylex.props(styles.sectionHeading)}>This week</h3>
      <button type="button" onClick={onShowActivity} {...stylex.props(styles.weekButton)}>
        <span>
          <b {...stylex.props(styles.homeCountValue)}>{total(weekDays.map((day) => day.uses))}</b>{" "}
          <span {...stylex.props(styles.muted)}>uses</span>
        </span>
        <span aria-hidden="true" {...stylex.props(styles.weekBars)}>
          {weekDays.map((day, index) => {
            const today = index === weekDays.length - 1;
            return (
              <span key={index} {...stylex.props(styles.weekDay)}>
                <i
                  {...stylex.props(styles.weekBar, today && styles.weekBarToday)}
                  style={{ height: Math.round((day.uses / busiest) * 28) }}
                />
                <span {...stylex.props(today ? styles.muted : styles.faint)}>{day.letter}</span>
              </span>
            );
          })}
        </span>
      </button>
      {used.map((skill) => (
        <button
          key={skill.name}
          type="button"
          onClick={() => onOpenSkill(skill)}
          {...stylex.props(styles.homeRow, styles.weekRow)}
        >
          <span {...stylex.props(styles.truncate)}>{skill.name}</span>
          <UseBar soft share={(skill.usesThisWeek ?? 0) / most} />
          <span {...stylex.props(styles.number, styles.end)}>{skill.usesThisWeek}</span>
        </button>
      ))}
    </section>
  );
}

function HomeAgents({
  rows,
  onOpenAgent,
}: {
  rows: readonly SkillRow[];
  onOpenAgent: (agent: AgentId) => void;
}) {
  const cut = nameOnlyIn(rows).length;
  return (
    <section aria-label="Agents" {...stylex.props(styles.homeSection)}>
      <div {...stylex.props(styles.sectionTop)}>
        <h3 {...stylex.props(styles.sectionHeading)}>Agents</h3>
        <span {...stylex.props(styles.sectionMeta)}>Uses this week</span>
      </div>
      {AGENTS.map((agent) => (
        <button
          key={agent}
          type="button"
          onClick={() => onOpenAgent(agent)}
          {...stylex.props(styles.homeRow, styles.agentRow)}
        >
          <AgentName agent={agent} />
          <span {...stylex.props(styles.agentSees)}>
            <span>
              {seenBy(rows, agent).length}{" "}
              {LISTS_SKILLS.has(agent) ? "in skill list" : "in its folders"}
            </span>
            {agent === "claude" && cut > 0 && (
              <span {...stylex.props(styles.warning)}>{cut} name only</span>
            )}
          </span>
          <span {...stylex.props(styles.number, styles.end)}>{weekByAgent[agent]}</span>
        </button>
      ))}
    </section>
  );
}

function HomeScreen({
  rows,
  onOpenSkill,
  onShowSkills,
  onShowActivity,
  onOpenAgent,
}: {
  rows: readonly SkillRow[];
  onOpenSkill: (skill: SkillRow) => void;
  onShowSkills: (show: SkillsFilter) => void;
  onShowActivity: () => void;
  onOpenAgent: (agent: AgentId) => void;
}) {
  return (
    <>
      <PageHeader title="Home" />
      <div {...stylex.props(styles.view)}>
        <section {...stylex.props(styles.page)}>
          <HomeNeeds rows={rows} onOpenSkill={onOpenSkill} onShowSkills={onShowSkills} />
          <div {...stylex.props(styles.homeColumns)}>
            <HomeWeek rows={rows} onOpenSkill={onOpenSkill} onShowActivity={onShowActivity} />
            <HomeAgents rows={rows} onOpenAgent={onOpenAgent} />
          </div>
        </section>
      </div>
    </>
  );
}

const FILTER_LABEL = {
  attention: "Needs attention",
  unused: "Not used in 30 days",
  broken: "Broken",
  warning: "Warnings",
  update: "Updates",
} satisfies Record<Exclude<SkillsFilter, "all">, string>;

const isShown = (skill: SkillRow, show: SkillsFilter) =>
  show === "all" ||
  (show === "attention"
    ? Boolean(skill.state)
    : show === "unused"
      ? usesOf(skill) === 0
      : skill.state === show);

function SkillsScreen({
  rows,
  show,
  onShow,
  onOpenSkill,
  onFix,
  onUpdateAll,
}: {
  rows: readonly SkillRow[];
  show: SkillsFilter;
  onShow: (show: SkillsFilter) => void;
  onOpenSkill: (skill: SkillRow) => void;
  onFix: (skill: SkillRow) => void;
  onUpdateAll: () => void;
}) {
  const [query, setQuery] = useState("");
  const [scope, setScope] = useState<Scope>("All");
  const visibleSkills = useMemo(() => {
    const normalized = query.trim().toLowerCase();
    return rows.filter(
      (skill) =>
        isShown(skill, show) &&
        (!normalized ||
          skill.name.includes(normalized) ||
          skill.description.toLowerCase().includes(normalized)) &&
        (scope === "All" ||
          skill.locations.includes(scope === "Global" ? "Global" : "agent-studio")),
    );
  }, [rows, show, query, scope]);
  const healthy = visibleSkills.filter((skill) => !skill.state);
  return (
    <>
      <PageHeader
        title="Skills"
        subtitle="Skill folders on this Mac. Skills that MCP servers serve are not shown."
      />
      <div {...stylex.props(styles.toolbar)}>
        <label {...stylex.props(styles.filterInput)}>
          <Search aria-hidden="true" size={13} />
          <input
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            aria-label="Filter skills"
            placeholder="Filter skills…"
            {...stylex.props(styles.input)}
          />
        </label>
        <div
          role="group"
          aria-label="Skill scope"
          {...stylex.props(styles.segmented, styles.inlineHideBelowNarrow, styles.segmentedInBar)}
        >
          {(["All", "Global", "Project"] satisfies Scope[]).map((item) => (
            <button
              key={item}
              type="button"
              aria-pressed={scope === item}
              onClick={() => setScope(item)}
              {...stylex.props(styles.segment, scope === item && styles.segmentOn)}
            >
              {item}
              {item === "Project" && <ChevronDown aria-hidden="true" size={12} />}
            </button>
          ))}
        </div>
        {show === "all" ? (
          <button
            type="button"
            {...stylex.props(styles.outlineButton, styles.inlineHideBelowMedium)}
          >
            <ListFilter aria-hidden="true" size={13} />
            Filter
          </button>
        ) : (
          <button
            type="button"
            aria-label={`Clear filter: ${FILTER_LABEL[show]}`}
            onClick={() => onShow("all")}
            {...stylex.props(styles.outlineButton)}
          >
            {FILTER_LABEL[show]}
            <X aria-hidden="true" size={12} />
          </button>
        )}
        <span {...stylex.props(styles.toolbarEnd)}>
          <span {...stylex.props(styles.toolbarCount)}>{visibleSkills.length} skills</span>
          <button type="button" {...stylex.props(styles.outlineButton, styles.inlineHideBelowWide)}>
            <span {...stylex.props(styles.faint)}>Sort:</span> Name
            <ChevronDown aria-hidden="true" size={12} />
          </button>
          <span
            role="group"
            aria-label="Layout"
            {...stylex.props(styles.segmented, styles.inlineHideBelowWide, styles.segmentedInBar)}
          >
            <button
              type="button"
              aria-label="List"
              aria-pressed="true"
              {...stylex.props(styles.segment, styles.segmentOn)}
            >
              <List aria-hidden="true" size={14} />
            </button>
            <button
              type="button"
              aria-label="Grid"
              aria-pressed="false"
              {...stylex.props(styles.segment)}
            >
              <LayoutGrid aria-hidden="true" size={14} />
            </button>
          </span>
        </span>
      </div>
      <div {...stylex.props(styles.view)}>
        <section {...stylex.props(styles.page)}>
          <div {...stylex.props(styles.groups)}>
            {homeGroups.map((group) => {
              const groupRows = inState(visibleSkills, group.state);
              return (
                groupRows.length > 0 && (
                  <SkillGroup
                    key={group.state}
                    label={group.label}
                    rows={groupRows}
                    action={
                      group.state === "update"
                        ? { label: "Update all", onClick: onUpdateAll }
                        : undefined
                    }
                    onOpenSkill={onOpenSkill}
                    onFix={onFix}
                  />
                )
              );
            })}
            {healthy.length > 0 && (
              <SkillGroup label="Healthy" rows={healthy} onOpenSkill={onOpenSkill} onFix={onFix} />
            )}
            {visibleSkills.length === 0 && (
              <p {...stylex.props(styles.empty)}>No skills match this filter.</p>
            )}
          </div>
        </section>
      </div>
    </>
  );
}

function PluginsScreen({ onOpenSkill }: { onOpenSkill: (skill: SkillRow) => void }) {
  return (
    <>
      <PageHeader
        title="Plugin skills"
        subtitle="Shipped inside agent plugins and updated with them - managed by the plugin, not by Skill Studio."
      />
      <div {...stylex.props(styles.view)}>
        <section {...stylex.props(styles.page)}>
          {pluginGroups.map((group) => (
            <article key={group.name} {...stylex.props(styles.pluginGroup)}>
              <header {...stylex.props(styles.pluginHeader)}>
                <AgentIcon agent={group.agent} size={14} />
                <strong {...stylex.props(styles.pluginName)}>{group.name}</strong>
                <small {...stylex.props(styles.faint)}>v{group.version}</small>
                <small {...stylex.props(styles.pluginCount)}>{group.skills.length} skills</small>
              </header>
              <div {...stylex.props(styles.pluginCard)}>
                {group.skills.map(([name, description, tokenCount]) => (
                  <button
                    key={name}
                    type="button"
                    onClick={() =>
                      onOpenSkill({
                        ...skillNamed(name),
                        description,
                        source: `${group.name} plugin`,
                        harnesses: [group.agent],
                        claudeLink: undefined,
                        fullTokens: tokenCount,
                      })
                    }
                    {...stylex.props(styles.pluginRow)}
                  >
                    <span {...stylex.props(styles.pluginSkill, styles.truncate)}>{name}</span>
                    <span {...stylex.props(styles.pluginDescription, styles.hideBelowNarrow)}>
                      {description}
                    </span>
                    <span {...stylex.props(styles.number)}>{tokenCount}</span>
                  </button>
                ))}
              </div>
            </article>
          ))}
        </section>
      </div>
    </>
  );
}

// Packs: the labels, summaries and skip reasons copy the app's Packs page and the core's plan text.
interface PackSkill {
  name: string;
  scope: string;
  edited?: boolean;
  behind?: boolean;
}

interface MockPack {
  source: string;
  kind: "skills.sh" | "dotagents" | "Plugin";
  skills: readonly PackSkill[];
  newUpstream: readonly string[];
  /** Set for plugin packs: the agent, not Skill Studio, updates and removes them. */
  updateCommand?: string;
}

type PackIntent =
  | { kind: "update"; source: string | null }
  | { kind: "remove"; source: string }
  | { kind: "add"; source: string; skills: readonly string[] };

interface PackStep {
  skill: string;
  scope: string;
  skip: string | null;
}

const EDITED_REASON = "has local edits, which the owner tool would overwrite or delete";
// A source the demo has no pack for ships these skills.
const ADD_PACK_SKILLS = ["sql-review", "pr-review"];

// The core reads the source's skills upstream; the demo's upstream is each pack's
// installed skills plus its new upstream ones.
function upstreamSkills(packs: readonly MockPack[], source: string): readonly string[] {
  const pack = packs.find((each) => each.source === source && each.kind === "skills.sh");
  if (!pack) return ADD_PACK_SKILLS;
  return [...new Set([...pack.skills.map((skill) => skill.name), ...pack.newUpstream])].sort();
}

const initialPacks: readonly MockPack[] = [
  {
    source: "sergical/skills",
    kind: "skills.sh",
    skills: [
      { name: "add-customer-story", scope: "Global" },
      { name: "commit", scope: "Global", edited: true, behind: true },
      { name: "new-branch", scope: "agent-studio" },
      { name: "prepare-videos", scope: "Global", behind: true },
    ],
    newUpstream: [],
  },
  {
    source: "getsentry/skills",
    kind: "skills.sh",
    skills: [
      { name: "backport-pr", scope: "Global" },
      { name: "code-review", scope: "Global" },
    ],
    newUpstream: ["sentry-workflow"],
  },
  {
    source: "figma@claude-plugins-official",
    kind: "Plugin",
    skills: pluginGroups[1].skills.map(([name]) => ({ name, scope: "Global" })),
    newUpstream: [],
    updateCommand: "claude plugin update figma@claude-plugins-official",
  },
];

const countSkills = (packs: readonly MockPack[], want: (skill: PackSkill) => boolean | undefined) =>
  packs.reduce((sum, pack) => sum + pack.skills.filter(want).length, 0);

function packSummary(pack: MockPack, checked: boolean) {
  const edited = countSkills([pack], (skill) => skill.edited);
  const behind = countSkills([pack], (skill) => skill.behind);
  const parts = [plural(pack.skills.length, "skill")];
  if (edited > 0) parts.push(`${edited} edited locally`);
  if (!checked) parts.push("upstream not checked");
  else if (pack.updateCommand) parts.push("no git source to check");
  else if (behind === 0 && pack.newUpstream.length === 0) parts.push("up to date");
  else parts.push(`${behind} behind upstream`);
  if (checked && pack.newUpstream.length > 0) {
    parts.push(`new upstream: ${pack.newUpstream.join(", ")}`);
  }
  return parts.join(", ");
}

function reportSummary(packs: readonly MockPack[], checked: boolean) {
  const edited = countSkills(packs, (skill) => skill.edited);
  const parts = [
    plural(packs.length, "pack"),
    plural(
      countSkills(packs, () => true),
      "skill",
    ),
  ];
  if (edited > 0) parts.push(`${edited} edited locally`);
  if (!checked) return [...parts, "upstream not checked (pass remote to check)"].join(", ");
  const behind = countSkills(packs, (skill) => skill.behind);
  const fresh = packs.reduce((sum, pack) => sum + pack.newUpstream.length, 0);
  return [...parts, `${behind} behind upstream`, `${fresh} new upstream`].join(", ");
}

function ownerReason(pack: MockPack, action: "update" | "remove") {
  if (!pack.updateCommand) return null;
  return action === "update"
    ? `A plugin. The agent updates it with ${pack.updateCommand}.`
    : "A plugin. Remove it in the agent.";
}

/** Each step's skip reason, as the core plans it; `null` when the step will run. */
function planSteps(packs: readonly MockPack[], intent: PackIntent): PackStep[] {
  if (intent.kind === "add") {
    const installed = (name: string) =>
      packs.some((pack) => pack.skills.some((s) => s.name === name && s.scope === "Global"));
    return intent.skills.map((skill) => ({
      skill,
      scope: "Global",
      skip: installed(skill) ? "already installed here" : null,
    }));
  }
  return packs
    .filter((pack) => intent.source === null || pack.source === intent.source)
    .flatMap((pack) =>
      pack.skills.map((skill) => ({
        skill: skill.name,
        scope: skill.scope,
        skip: pack.updateCommand
          ? intent.kind === "update"
            ? `a plugin; the agent updates it with ${pack.updateCommand}`
            : "a plugin; remove it in the agent"
          : skill.edited
            ? EDITED_REASON
            : null,
      })),
    );
}

/** Applies the steps that ran. Pack additions install through skills.sh, as in the core. */
function applyPackPlan(
  packs: readonly MockPack[],
  intent: PackIntent,
  steps: readonly PackStep[],
): MockPack[] {
  const run = steps.filter((step) => step.skip === null);
  const ran = new Set(run.map((step) => `${step.skill}:${step.scope}`));
  const didRun = (skill: PackSkill) => ran.has(`${skill.name}:${skill.scope}`);
  if (intent.kind === "add") {
    const added = run.map((step) => ({ name: step.skill, scope: step.scope }));
    const owner = (pack: MockPack) => pack.source === intent.source && pack.kind === "skills.sh";
    const withNew = packs.some(owner)
      ? packs.map((pack) => (owner(pack) ? { ...pack, skills: [...pack.skills, ...added] } : pack))
      : [
          ...packs,
          { source: intent.source, kind: "skills.sh" as const, skills: added, newUpstream: [] },
        ];
    return withNew.map((pack) =>
      pack.source === intent.source
        ? {
            ...pack,
            newUpstream: pack.newUpstream.filter((name) => !added.some((s) => s.name === name)),
          }
        : pack,
    );
  }
  const touched = (pack: MockPack) => intent.source === null || pack.source === intent.source;
  return packs.flatMap((pack) => {
    if (!touched(pack)) return [pack];
    if (intent.kind === "update") {
      const skills = pack.skills.map((s) => (didRun(s) ? { ...s, behind: false } : s));
      return [{ ...pack, skills }];
    }
    // Upstream still ships the removed skills, so the next check lists them as new.
    const kept = pack.skills.filter((skill) => !didRun(skill));
    const removed = pack.skills.filter(didRun).map((skill) => skill.name);
    const newUpstream = [...new Set([...pack.newUpstream, ...removed])].sort();
    return kept.length > 0 ? [{ ...pack, skills: kept, newUpstream }] : [];
  });
}

const PACK_VERB = { update: "Update", remove: "Remove", add: "Add" } as const;
const PACK_PLANNED = { update: "Will update", remove: "Will remove", add: "Will install" } as const;
const PACK_DONE = { update: "Updated", remove: "Removed", add: "Installed" } as const;
const PACK_SUMMARY_VERB = { update: "update", remove: "remove", add: "install" } as const;

function PackPlanDialog({
  intent,
  steps,
  onConfirm,
  onClose,
}: {
  intent: PackIntent;
  steps: readonly PackStep[];
  onConfirm: () => void;
  onClose: () => void;
}) {
  const [done, setDone] = useState(false);
  const {
    dialog,
    initialFocus: cancelButton,
    onKeyDown,
  } = useModalFocus<HTMLButtonElement>(onClose);
  // Confirm unmounts after it runs; move focus to Close so it stays in the dialog.
  useEffect(() => {
    if (done) cancelButton.current?.focus();
  }, [done, cancelButton]);
  const toRun = steps.filter((step) => step.skip === null).length;
  const skipped = steps.length - toRun;
  const title = done
    ? "Done"
    : intent.kind === "update" && intent.source === null
      ? "Update every pack?"
      : intent.kind === "add"
        ? `Add skills from ${intent.source}?`
        : `${PACK_VERB[intent.kind]} ${intent.source}?`;
  const summary = done
    ? `${PACK_DONE[intent.kind]} ${plural(toRun, "skill")}; ${skipped} skipped; 0 failed.`
    : `Would ${PACK_SUMMARY_VERB[intent.kind]} ${plural(toRun, "skill")}; ${skipped} skipped.`;
  return (
    <div {...stylex.props(styles.compareBackdrop)}>
      <section
        ref={dialog}
        role="alertdialog"
        aria-modal="true"
        aria-label={title}
        onKeyDown={onKeyDown}
        {...stylex.props(styles.compareDialog, styles.planDialog)}
      >
        <header {...stylex.props(styles.compareHeader)}>
          <h2 {...stylex.props(styles.sheetTitle)}>{title}</h2>
        </header>
        <p role="status" {...stylex.props(styles.planDescription)}>
          {summary}
        </p>
        <ul aria-label="Steps" {...stylex.props(styles.planSteps)}>
          {steps.map((step) => (
            <li key={`${step.skill}:${step.scope}`} {...stylex.props(styles.planStep)}>
              <span {...stylex.props(styles.planStepTop)}>
                <span {...stylex.props(styles.truncate)}>{step.skill}</span>
                <small {...stylex.props(styles.faint)}>{step.scope}</small>
                <span {...stylex.props(styles.planStepState)}>
                  {step.skip
                    ? "Skipped"
                    : done
                      ? PACK_DONE[intent.kind]
                      : PACK_PLANNED[intent.kind]}
                </span>
              </span>
              {step.skip && <small {...stylex.props(styles.muted)}>{step.skip}</small>}
            </li>
          ))}
        </ul>
        <footer {...stylex.props(styles.sheetFooter)}>
          {done ? (
            <button
              ref={cancelButton}
              type="button"
              onClick={onClose}
              {...stylex.props(styles.outlineButton)}
            >
              Close
            </button>
          ) : (
            <>
              <button
                ref={cancelButton}
                type="button"
                onClick={onClose}
                {...stylex.props(styles.outlineButton)}
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={toRun === 0}
                onClick={() => {
                  onConfirm();
                  setDone(true);
                }}
                {...stylex.props(styles.solidButton)}
              >
                {PACK_VERB[intent.kind]}
                {toRun > 0 && ` ${plural(toRun, "skill")}`}
              </button>
            </>
          )}
        </footer>
      </section>
    </div>
  );
}

function PackButton({
  disabledReason,
  onClick,
  children,
}: {
  disabledReason: string | null;
  onClick: () => void;
  children: ReactNode;
}) {
  const button = (
    <button
      type="button"
      disabled={disabledReason !== null}
      onClick={onClick}
      {...stylex.props(styles.outlineButton, styles.packButton)}
    >
      {children}
    </button>
  );
  return disabledReason === null ? button : <span title={disabledReason}>{button}</span>;
}

function PacksScreen() {
  const [packs, setPacks] = useState<readonly MockPack[]>(initialPacks);
  const [checked, setChecked] = useState(false);
  const [addSource, setAddSource] = useState("");
  const [plan, setPlan] = useState<{ intent: PackIntent; steps: PackStep[] } | null>(null);
  const open = (intent: PackIntent) => setPlan({ intent, steps: planSteps(packs, intent) });
  const canUpdateAll = packs.some((pack) => ownerReason(pack, "update") === null);
  return (
    <>
      <PageHeader
        title="Packs"
        subtitle="Sources that ship your skills. Each change shows its plan before it runs."
        actions={
          <>
            <button
              type="button"
              onClick={() => setChecked(true)}
              {...stylex.props(styles.outlineButton)}
            >
              <RefreshCw aria-hidden="true" size={12} />
              Check upstream
            </button>
            <button
              type="button"
              disabled={!canUpdateAll}
              onClick={() => open({ kind: "update", source: null })}
              {...stylex.props(styles.outlineButton)}
            >
              Update all
            </button>
          </>
        }
      />
      <form
        onSubmit={(event) => {
          event.preventDefault();
          const source = addSource.trim();
          if (source) open({ kind: "add", source, skills: upstreamSkills(packs, source) });
        }}
        {...stylex.props(styles.toolbar)}
      >
        <span {...stylex.props(styles.packAdd)}>
          <label {...stylex.props(styles.filterInput)}>
            <input
              value={addSource}
              onChange={(event) => setAddSource(event.target.value)}
              aria-label="Pack source"
              placeholder="owner/repo or git URL"
              {...stylex.props(styles.input)}
            />
          </label>
          <button
            type="submit"
            disabled={addSource.trim() === ""}
            {...stylex.props(styles.outlineButton)}
          >
            Add pack
          </button>
        </span>
      </form>
      <div {...stylex.props(styles.view)}>
        <section {...stylex.props(styles.page)}>
          <p {...stylex.props(styles.packSummary)}>{reportSummary(packs, checked)}</p>
          <ul aria-label="Packs" {...stylex.props(styles.pluginCard, styles.packList)}>
            {packs.map((pack) => (
              <li
                key={`${pack.kind}:${pack.source}`}
                aria-label={pack.source}
                {...stylex.props(styles.packRow)}
              >
                <span {...stylex.props(styles.pluginSkill, styles.truncate)}>{pack.source}</span>
                <small {...stylex.props(styles.faint, styles.hideBelowNarrow)}>{pack.kind}</small>
                <span {...stylex.props(styles.pluginDescription, styles.hideBelowNarrow)}>
                  {packSummary(pack, checked)}
                </span>
                <span {...stylex.props(styles.packActions)}>
                  {checked && pack.newUpstream.length > 0 && (
                    <PackButton
                      disabledReason={null}
                      onClick={() =>
                        open({ kind: "add", source: pack.source, skills: pack.newUpstream })
                      }
                    >
                      Add {pack.newUpstream.length} new
                    </PackButton>
                  )}
                  <PackButton
                    disabledReason={ownerReason(pack, "update")}
                    onClick={() => open({ kind: "update", source: pack.source })}
                  >
                    Update
                  </PackButton>
                  <PackButton
                    disabledReason={ownerReason(pack, "remove")}
                    onClick={() => open({ kind: "remove", source: pack.source })}
                  >
                    Remove
                  </PackButton>
                </span>
              </li>
            ))}
          </ul>
        </section>
      </div>
      {plan && (
        <PackPlanDialog
          intent={plan.intent}
          steps={plan.steps}
          onConfirm={() => setPacks((current) => applyPackPlan(current, plan.intent, plan.steps))}
          onClose={() => {
            setPlan(null);
            setAddSource("");
          }}
        />
      )}
    </>
  );
}

// The agents whose skill list Skill Studio can estimate. The rest only show their folders.
const LISTS_SKILLS: ReadonlySet<AgentId> = new Set(["claude", "codex"]);

// One number for each of the last 30 days, oldest first. The calendar starts on a Thursday.
const dayUses = [
  14, 17, 5, 3, 16, 13, 18, 15, 12, 4, 2, 19, 14, 11, 6, 5, 3, 4, 17, 16, 12, 8, 6, 4, 3, 14, 15,
  12, 13, 9,
];
const DAYS_BEFORE_FIRST = 3;
const FIRST_DAY = 12;
const DAYS_IN_FIRST_MONTH = 30;
const BUSIEST_DAY = Math.max(...dayUses);

function dayLabel(index: number) {
  if (index === dayUses.length - 1) return "Today";
  const day = FIRST_DAY + index;
  if (index === 0) return `Nov ${day}`;
  if (day <= DAYS_IN_FIRST_MONTH) return String(day);
  return day === DAYS_IN_FIRST_MONTH + 1 ? "Dec 1" : String(day - DAYS_IN_FIRST_MONTH);
}

const heatStyle = (uses: number) =>
  [styles.heat1, styles.heat2, styles.heat3, styles.heat4][
    Math.min(3, Math.floor((uses / BUSIEST_DAY) * 4))
  ];

const triggers = [
  { name: "Typed", uses: 91 },
  { name: "Called by the model", uses: 206 },
  { name: "SKILL.md read", uses: 13 },
] as const;
const projects = [
  { name: "agent-studio", uses: 168 },
  { name: "acme-web", uses: 84 },
  { name: "acme-api", uses: 58 },
] as const;

function UseRow({
  label,
  uses,
  of,
  action,
}: {
  label: ReactNode;
  uses: number;
  of: number;
  action?: () => void;
}) {
  return (
    <div {...stylex.props(styles.barRow)}>
      {action ? (
        <button type="button" onClick={action} {...stylex.props(styles.barName)}>
          {label}
        </button>
      ) : (
        <span {...stylex.props(styles.barName)}>{label}</span>
      )}
      <UseBar share={uses / of} />
      <span {...stylex.props(styles.number, styles.end)}>{uses}</span>
    </div>
  );
}

function ActivityScreen({
  rows,
  onOpenSkill,
}: {
  rows: readonly SkillRow[];
  onOpenSkill: (skill: SkillRow) => void;
}) {
  const used = rows.filter((skill) => usesOf(skill) > 0).sort((a, b) => usesOf(b) - usesOf(a));
  const all = total(used.map(usesOf));
  const byAgent = AGENTS.map((agent) => ({
    agent,
    uses: total(used.map((skill) => usesBy(skill, agent))),
  }));
  return (
    <>
      <PageHeader
        title="Activity"
        actions={
          <>
            <button type="button" {...stylex.props(styles.outlineButton)}>
              <Layers aria-hidden="true" size={13} />
              All agents
              <ChevronDown aria-hidden="true" size={12} />
            </button>
            <button
              type="button"
              {...stylex.props(styles.outlineButton, styles.inlineHideBelowNarrow)}
            >
              Any trigger
              <ChevronDown aria-hidden="true" size={12} />
            </button>
          </>
        }
      />
      <div {...stylex.props(styles.view)}>
        <section {...stylex.props(styles.page)}>
          <p {...stylex.props(styles.pageNote)}>
            From agent sessions recorded on this Mac. Skill Studio does not ask MCP servers for the
            skills they serve.
          </p>
          <div {...stylex.props(styles.activityLayout)}>
            <div {...stylex.props(styles.activityColumn)}>
              <section aria-label="Last 30 days">
                <div {...stylex.props(styles.sectionTop)}>
                  <h3 {...stylex.props(styles.sectionHeading)}>Last 30 days</h3>
                  <span {...stylex.props(styles.sectionMeta)}>{all} uses</span>
                </div>
                <div {...stylex.props(styles.calendar)}>
                  {["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].map((day) => (
                    <span key={day} aria-hidden="true" {...stylex.props(styles.calendarHead)}>
                      {day}
                    </span>
                  ))}
                  {dayUses.map((uses, index) => (
                    <span
                      key={index}
                      title={plural(uses, "use")}
                      {...stylex.props(
                        styles.calendarDay,
                        heatStyle(uses),
                        index === dayUses.length - 1 && styles.calendarToday,
                      )}
                      style={index === 0 ? { gridColumnStart: DAYS_BEFORE_FIRST + 1 } : undefined}
                    >
                      {dayLabel(index)}
                    </span>
                  ))}
                </div>
                <div {...stylex.props(styles.heatLegend)} aria-hidden="true">
                  Uses a day 0
                  <i {...stylex.props(styles.legendCell, styles.heat1)} />
                  <i {...stylex.props(styles.legendCell, styles.heat2)} />
                  <i {...stylex.props(styles.legendCell, styles.heat3)} />
                  <i {...stylex.props(styles.legendCell, styles.heat4)} />
                  {BUSIEST_DAY}
                </div>
              </section>
              <div>
                <p {...stylex.props(styles.barLabel)}>Agents</p>
                {byAgent.map(({ agent, uses }) => (
                  <UseRow key={agent} label={<AgentName agent={agent} />} uses={uses} of={all} />
                ))}
              </div>
              <div>
                <p {...stylex.props(styles.barLabel)}>Trigger</p>
                {triggers.map(({ name, uses }) => (
                  <UseRow key={name} label={name} uses={uses} of={all} />
                ))}
              </div>
            </div>
            <div {...stylex.props(styles.activityColumn)}>
              <section aria-label="Skills">
                <div {...stylex.props(styles.sectionTop)}>
                  <h3 {...stylex.props(styles.sectionHeading)}>Skills</h3>
                  <span {...stylex.props(styles.sectionMeta)}>{used.length} skills</span>
                </div>
                {used.map((skill) => (
                  <div key={skill.name} {...stylex.props(styles.barRow, styles.skillBarRow)}>
                    <button
                      type="button"
                      onClick={() => onOpenSkill(skill)}
                      {...stylex.props(styles.barName)}
                    >
                      <span {...stylex.props(styles.truncate)}>{skill.name}</span>
                    </button>
                    <span {...stylex.props(styles.barAgents)}>
                      {AGENTS.filter((agent) => usesBy(skill, agent) > 0).map((agent) => (
                        <AgentIcon key={agent} agent={agent} size={13} />
                      ))}
                    </span>
                    <span {...stylex.props(styles.barWhen)}>{skill.lastUsed}</span>
                    <span {...stylex.props(styles.number, styles.end)}>{usesOf(skill)}</span>
                    <UseBar share={usesOf(skill) / usesOf(used[0])} />
                  </div>
                ))}
              </section>
              <section aria-label="Projects">
                <div {...stylex.props(styles.sectionTop)}>
                  <h3 {...stylex.props(styles.sectionHeading)}>Projects</h3>
                </div>
                {projects.map(({ name, uses }) => (
                  <UseRow key={name} label={name} uses={uses} of={projects[0].uses} />
                ))}
              </section>
            </div>
          </div>
        </section>
      </div>
    </>
  );
}

function BudgetPreview({ rows }: { rows: readonly SkillRow[] }) {
  const [text, setText] = useState("");
  const [tried, setTried] = useState<number | null>(null);
  const typed = Number(text);
  const canTry = text.trim() !== "" && typed > 0 && typed <= 100;
  const seen = seenBy(rows, "claude");
  const change =
    tried === null
      ? 0
      : seen.filter((skill) => fits(skill, tried)).length -
        seen.filter((skill) => fits(skill)).length;
  return (
    <div {...stylex.props(styles.box)}>
      <p {...stylex.props(styles.boxTitle)}>Preview a different budget</p>
      <p {...stylex.props(styles.pageNote)}>
        An estimate only. To change the budget, edit it under Claude Code settings.
      </p>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          if (canTry) setTried(typed);
        }}
        {...stylex.props(styles.budgetForm)}
      >
        <label htmlFor="mock-listing-budget" {...stylex.props(styles.budgetLabel)}>
          Try a budget, in percent of the context window
        </label>
        <span {...stylex.props(styles.filterInput, styles.budgetInput)}>
          <input
            id="mock-listing-budget"
            inputMode="decimal"
            placeholder="2 (percent)"
            value={text}
            onChange={(event) => setText(event.target.value)}
            {...stylex.props(styles.input)}
          />
        </span>
        <button
          type="submit"
          disabled={!canTry}
          {...stylex.props(styles.outlineButton, styles.hitArea)}
        >
          Compare
        </button>
      </form>
      <p role="status" {...stylex.props(styles.budgetResult)}>
        {tried !== null &&
          `At ${(tried * BUDGET_CHARACTERS_PER_PERCENT).toLocaleString("en-US")} characters, ${
            change === 0
              ? "0 entries change."
              : `${Math.abs(change)} ${change > 0 ? "more" : "fewer"} fit in full.`
          }`}
      </p>
    </div>
  );
}

function AgentSees({
  rows,
  agent,
  onOpenSkill,
}: {
  rows: readonly SkillRow[];
  agent: AgentId;
  onOpenSkill: (skill: SkillRow) => void;
}) {
  const { copied, copy } = useCopyFlash();
  const name = agentLabels[agent];
  const seen = seenBy(rows, agent).length;
  const cut = agent === "claude" ? nameOnlyIn(rows) : [];
  const described = seen - cut.length;
  return (
    <>
      <p {...stylex.props(styles.pageNote)}>
        Estimated from skill folders and recorded sessions on this Mac. Skill Studio does not ask
        MCP servers for the skills they serve.
      </p>
      <section aria-label={`What ${name} sees`} {...stylex.props(styles.homeSection)}>
        <h3 {...stylex.props(styles.sectionHeading)}>What {name} sees</h3>
        <div {...stylex.props(styles.summaryCard)}>
          <p {...stylex.props(styles.summaryLine)}>
            <b {...stylex.props(styles.homeCountValue)}>
              {LISTS_SKILLS.has(agent) ? `${described} of ${seen}` : seen}
            </b>{" "}
            {LISTS_SKILLS.has(agent) ? "skills keep a description" : "skills in its folders"}
          </p>
          {cut.length > 0 && (
            <>
              <div aria-hidden="true" {...stylex.props(styles.fitBar)}>
                <i {...stylex.props(styles.fitFull)} style={{ flex: described }} />
                <i {...stylex.props(styles.fitNameOnly)} style={{ flex: cut.length }} />
              </div>
              <div {...stylex.props(styles.fitLegend)}>
                <span {...stylex.props(styles.fitLegendItem)}>
                  <i {...stylex.props(styles.fitDot, styles.fitFull)} />
                  Full description <b {...stylex.props(styles.fitCount)}>{described}</b>
                </span>
                <span {...stylex.props(styles.fitLegendItem)}>
                  <i {...stylex.props(styles.fitDot, styles.fitNameOnly)} />
                  Name only <b {...stylex.props(styles.fitCount)}>{cut.length}</b>
                </span>
              </div>
            </>
          )}
          <p {...stylex.props(styles.summaryNote)}>
            {agent === "claude"
              ? `Budget ${(BUDGET_PERCENT * BUDGET_CHARACTERS_PER_PERCENT).toLocaleString("en-US")} characters of a 200,000-token context window`
              : agent === "codex"
                ? "Budget 8,000 characters"
                : `Skill Studio has no budget estimate for ${name}.`}
          </p>
        </div>
      </section>
      {agent === "claude" && (
        <>
          <section aria-label="Claude Code settings" {...stylex.props(styles.homeSection)}>
            <h3 {...stylex.props(styles.sectionHeading)}>Claude Code settings</h3>
            <div {...stylex.props(styles.settingRow)}>
              <span {...stylex.props(styles.settingCell)}>
                Skill list budget
                <code {...stylex.props(styles.settingKey)}>skillListingBudgetFraction</code>
              </span>
              <span {...stylex.props(styles.settingCell)}>
                {BUDGET_PERCENT}% of context
                <span {...stylex.props(styles.settingKey, styles.settingSource)}>Default</span>
              </span>
              <button type="button" {...stylex.props(styles.outlineButton)}>
                Edit
              </button>
            </div>
          </section>
          {cut.length > 0 && (
            <section aria-label="Skills that don’t fit" {...stylex.props(styles.homeSection)}>
              <div {...stylex.props(styles.sectionTop)}>
                <h3 {...stylex.props(styles.sectionHeading)}>Don’t fit · {cut.length}</h3>
                <span {...stylex.props(styles.sectionMeta)}>
                  <span {...stylex.props(styles.hideBelowMedium)}>
                    Fewest uses in 30 days first
                  </span>
                  <button
                    type="button"
                    onClick={() =>
                      copy(
                        `Use the Skill Studio MCP listing tool to check which skills Claude Code lists by name only or not at all. Then help me decide which to park so the rest keep their descriptions. They are: ${namesOf(cut)}.`,
                      )
                    }
                    {...stylex.props(styles.quietButton)}
                  >
                    <Copy aria-hidden="true" size={12} />
                    <span aria-live="polite">{copied ? "Copied" : "Copy agent prompt"}</span>
                  </button>
                </span>
              </div>
              {cut.map((skill) => (
                <button
                  key={skill.name}
                  type="button"
                  onClick={() => onOpenSkill(skill)}
                  {...stylex.props(styles.cutRow)}
                >
                  <span {...stylex.props(styles.truncate)}>{skill.name}</span>
                  <span {...stylex.props(styles.number)}>Name only</span>
                  <span {...stylex.props(styles.number, styles.end)}>
                    {plural(usesBy(skill, "claude"), "use")}
                  </span>
                </button>
              ))}
            </section>
          )}
          <BudgetPreview rows={rows} />
        </>
      )}
    </>
  );
}

// Labels and sentences match apps/desktop SessionsView.
const sessionFindings = [
  {
    name: "add-customer-story",
    sessions: "name only in 96 · possibly missed in 1",
    flags: "Possibly missed · No description now",
  },
  {
    name: "agent-browser",
    sessions: "name only in 96 · used in 11",
    flags: "Used by name only · No description now",
  },
] as const;

function AgentUsed({
  rows,
  agent,
  onOpenSkill,
}: {
  rows: readonly SkillRow[];
  agent: AgentId;
  onOpenSkill: (skill: SkillRow) => void;
}) {
  const name = agentLabels[agent];
  const used = rows
    .filter((skill) => usesBy(skill, agent) > 0)
    .sort((a, b) => usesBy(b, agent) - usesBy(a, agent));
  return (
    <>
      {agent === "claude" && (
        <section aria-label="What Claude Code used" {...stylex.props(styles.homeSection)}>
          <h3 {...stylex.props(styles.sectionHeading)}>What Claude Code used</h3>
          <div {...stylex.props(styles.summaryCard)}>
            <p {...stylex.props(styles.summaryLine)}>
              <b {...stylex.props(styles.homeCountValue)}>38 of 100</b> recent sessions used a skill
            </p>
            <p {...stylex.props(styles.summaryNote)}>
              1 possibly missed one · 96 recorded the skill list
            </p>
          </div>
        </section>
      )}
      <section aria-label="Uses in 30 days" {...stylex.props(styles.homeSection)}>
        <div {...stylex.props(styles.sectionTop)}>
          <h3 {...stylex.props(styles.sectionHeading)}>Uses in 30 days</h3>
          {used.length > 0 && (
            <span {...stylex.props(styles.sectionMeta)}>
              {total(used.map((skill) => usesBy(skill, agent)))} across{" "}
              {plural(used.length, "skill")}
            </span>
          )}
        </div>
        {used.map((skill) => (
          <UseRow
            key={skill.name}
            label={skill.name}
            uses={usesBy(skill, agent)}
            of={usesBy(used[0], agent)}
            action={() => onOpenSkill(skill)}
          />
        ))}
        {used.length === 0 && (
          <p {...stylex.props(styles.pageNote)}>{name} used no skill in 30 days.</p>
        )}
      </section>
      {agent === "claude" && (
        <section aria-label="Findings" {...stylex.props(styles.homeSection)}>
          <h3 {...stylex.props(styles.sectionHeading)}>Findings · {sessionFindings.length}</h3>
          <ul {...stylex.props(styles.plainList)}>
            {sessionFindings.map((finding) => (
              <li key={finding.name} {...stylex.props(styles.findingRow)}>
                <span>{finding.name}</span>
                <span {...stylex.props(styles.findingFlags)}>{finding.flags}</span>
                <span {...stylex.props(styles.findingMeta)}>Sessions: {finding.sessions}</span>
              </li>
            ))}
          </ul>
        </section>
      )}
    </>
  );
}

const AGENT_TABS = [
  { id: "sees", label: "What it sees" },
  { id: "used", label: "What it used" },
] as const;
type AgentTab = (typeof AGENT_TABS)[number]["id"];

function AgentsScreen({
  rows,
  agent,
  tab,
  onPickTab,
  onPickAgent,
  onOpenSkill,
}: {
  rows: readonly SkillRow[];
  agent: AgentId;
  tab: AgentTab;
  onPickTab: (tab: AgentTab) => void;
  onPickAgent: (agent: AgentId) => void;
  onOpenSkill: (skill: SkillRow) => void;
}) {
  return (
    <>
      <PageHeader
        title="Agents"
        actions={
          <label {...stylex.props(styles.outlineButton, styles.picker)}>
            {agentLabels[agent]}
            <ChevronDown aria-hidden="true" size={12} />
            <select
              aria-label="Agent"
              value={agent}
              onChange={(event) => {
                const picked = AGENTS.find((id) => id === event.target.value);
                if (picked) onPickAgent(picked);
              }}
              {...stylex.props(styles.pickerSelect)}
            >
              {AGENTS.map((id) => (
                <option key={id} value={id}>
                  {agentLabels[id]}
                </option>
              ))}
            </select>
          </label>
        }
      />
      <div
        role="group"
        aria-label="Agent report"
        {...stylex.props(styles.toolbar, styles.pageTabs)}
      >
        {AGENT_TABS.map(({ id, label }) => (
          <button
            key={id}
            type="button"
            aria-pressed={tab === id}
            onClick={() => onPickTab(id)}
            {...stylex.props(styles.pageTab, tab === id && styles.pageTabOn)}
          >
            {label}
          </button>
        ))}
      </div>
      <div key={tab} {...stylex.props(styles.view)}>
        <section {...stylex.props(styles.page, styles.pageRoomy)}>
          {tab === "sees" ? (
            <AgentSees rows={rows} agent={agent} onOpenSkill={onOpenSkill} />
          ) : (
            <AgentUsed rows={rows} agent={agent} onOpenSkill={onOpenSkill} />
          )}
        </section>
      </div>
    </>
  );
}

function ParkedScreen({
  parked,
  onOpenSkill,
  onFix,
}: {
  parked: readonly SkillRow[];
  onOpenSkill: (skill: SkillRow) => void;
  onFix: (skill: SkillRow) => void;
}) {
  return (
    <>
      <PageHeader title="Parked" subtitle="Turned off for every agent. Unpark to bring one back." />
      <div {...stylex.props(styles.view)}>
        <section {...stylex.props(styles.page)}>
          <div {...stylex.props(styles.groups)}>
            {parked.map((skill) => (
              <SkillListRow
                key={skill.name}
                skill={skill}
                onOpen={() => onOpenSkill(skill)}
                onFix={() => onFix(skill)}
              />
            ))}
            {parked.length === 0 && <p {...stylex.props(styles.empty)}>Nothing is parked.</p>}
          </div>
        </section>
      </div>
    </>
  );
}

const destinations = [
  { id: "universal", name: "Universal", global: "~/.agents/skills", project: ".agents/skills" },
  { id: "claude", name: "Claude Code", global: "~/.claude/skills", project: ".claude/skills" },
  { id: "codex", name: "Codex", global: "~/.codex/skills", project: ".codex/skills" },
  {
    id: "opencode",
    name: "OpenCode",
    global: "~/.config/opencode/skills",
    project: ".opencode/skills",
  },
  { id: "pi", name: "pi", global: "~/.pi/agent/skills", project: ".pi/skills" },
  { id: "cursor", name: "Cursor", global: "~/.cursor/skills", project: ".cursor/skills" },
  { id: "grok", name: "Grok Build", global: "~/.grok/skills", project: ".grok/skills" },
] satisfies ReadonlyArray<{ id: Harness; name: string; global: string; project: string }>;

const methodNotes = {
  "skills.sh": "Tracked in .skill-lock.json. Installs to Universal.",
  dotagents: "Tracked in agents.toml. Installs to Universal.",
  Copy: "Copies the folder. No lock file tracks it.",
} satisfies Record<InstallMethod, string>;

function AddSkillSheet({
  onClose,
  onInstall,
}: {
  onClose: () => void;
  onInstall: (skill: SkillRow) => void;
}) {
  const { dialog, initialFocus: sourceInput, onKeyDown } = useModalFocus<HTMLInputElement>(onClose);
  const [source, setSource] = useState("");
  const [method, setMethod] = useState<InstallMethod>("skills.sh");
  const [scope, setScope] = useState<"Global" | "Project">("Global");
  const [picked, setPicked] = useState<readonly Harness[]>(["universal", "claude"]);
  const universal = picked.includes("universal");
  const coveredByUniversal = (id: Harness) => universal && READS_UNIVERSAL.includes(id);
  const togglePick = (id: Harness) =>
    setPicked((current) =>
      current.includes(id) ? current.filter((item) => item !== id) : [...current, id],
    );
  const trimmed = source.trim();
  const skillName = trimmed.replace(/\/$/, "").split("/").pop() ?? "";
  const harnesses = destinations
    .map((destination) => destination.id)
    .filter((id) => picked.includes(id) || coveredByUniversal(id));

  const installSkill = () =>
    onInstall({
      name: skillName || "new-skill",
      description: skillName.endsWith("frontend-design")
        ? "Create distinctive, production-grade frontend interfaces."
        : `Added from ${trimmed}.`,
      source: trimmed.split("/").slice(0, 2).join("/"),
      locations: [scope === "Global" ? "Global" : "agent-studio"],
      harnesses,
      claudeLink: picked.includes("claude") && universal ? "linked" : undefined,
      method,
      isNew: true,
      listTokens: 12,
      fullTokens: "1.4k",
    });

  return (
    <div {...stylex.props(styles.sheetBackdrop)}>
      <button
        type="button"
        aria-label="Close add skill"
        tabIndex={-1}
        onClick={onClose}
        {...stylex.props(styles.sheetScrim)}
      />
      <section
        ref={dialog}
        role="dialog"
        aria-modal="true"
        aria-label="Add skill"
        onKeyDown={onKeyDown}
        {...stylex.props(styles.sheet)}
      >
        <header {...stylex.props(styles.sheetHeader)}>
          <h2 {...stylex.props(styles.sheetTitle)}>Add skill</h2>
          <button
            type="button"
            aria-label="Close"
            onClick={onClose}
            {...stylex.props(styles.iconButton)}
          >
            <X aria-hidden="true" size={15} />
          </button>
        </header>
        <div role="tablist" aria-label="Add skill method" {...stylex.props(styles.sheetTabs)}>
          <button
            type="button"
            role="tab"
            aria-selected="true"
            {...stylex.props(styles.sheetTab, styles.sheetTabOn)}
          >
            Add by source
          </button>
          <button type="button" role="tab" aria-selected="false" {...stylex.props(styles.sheetTab)}>
            Browse skills.sh
          </button>
        </div>
        <div {...stylex.props(styles.sheetBody)}>
          <label {...stylex.props(styles.field)}>
            <span {...stylex.props(styles.caption)}>Source</span>
            <input
              ref={sourceInput}
              value={source}
              onChange={(event) => setSource(event.target.value)}
              aria-label="Skill source"
              placeholder="owner/repo, a GitHub URL, a skills.sh URL, or a local path"
              {...stylex.props(styles.textInput)}
            />
            <small {...stylex.props(styles.fieldHelp)}>
              {trimmed ? `github · ${trimmed}` : "Paste a repo, URL, or path to get started."}
            </small>
          </label>
          {skillName && (
            <div {...stylex.props(styles.field)}>
              <span {...stylex.props(styles.caption)}>Skills</span>
              <span {...stylex.props(styles.foundSkill)}>
                <Folder aria-hidden="true" size={14} {...stylex.props(styles.faint)} />
                {skillName}
              </span>
            </div>
          )}
          <div {...stylex.props(styles.field)}>
            <span {...stylex.props(styles.caption)}>Method</span>
            <div role="group" aria-label="Install method" {...stylex.props(styles.segmented)}>
              {(["skills.sh", "dotagents", "Copy"] satisfies InstallMethod[]).map((item) => (
                <button
                  key={item}
                  type="button"
                  aria-pressed={method === item}
                  onClick={() => setMethod(item)}
                  {...stylex.props(styles.segment, method === item && styles.segmentOn)}
                >
                  {item}
                </button>
              ))}
            </div>
            <small {...stylex.props(styles.fieldHelp)}>{methodNotes[method]}</small>
          </div>
          <div {...stylex.props(styles.field)}>
            <span {...stylex.props(styles.caption)}>Scope</span>
            <div role="group" aria-label="Install scope" {...stylex.props(styles.segmented)}>
              {(["Global", "Project"] as const).map((item) => (
                <button
                  key={item}
                  type="button"
                  aria-pressed={scope === item}
                  onClick={() => setScope(item)}
                  {...stylex.props(styles.segment, scope === item && styles.segmentOn)}
                >
                  {item}
                </button>
              ))}
            </div>
          </div>
          <div {...stylex.props(styles.field)}>
            <span {...stylex.props(styles.caption)}>Destination</span>
            {destinations.map((destination) => {
              const covered = coveredByUniversal(destination.id);
              const checked = covered || picked.includes(destination.id);
              return (
                <label key={destination.id} {...stylex.props(styles.destination)}>
                  {destination.id === "universal" ? (
                    <Folder aria-hidden="true" size={15} />
                  ) : (
                    <AgentIcon agent={destination.id} size={15} />
                  )}
                  <span {...stylex.props(styles.destinationCopy)}>
                    <span>{destination.name}</span>
                    <code {...stylex.props(styles.destinationPath)}>
                      {scope === "Global" ? destination.global : destination.project}
                    </code>
                  </span>
                  <input
                    type="checkbox"
                    checked={checked}
                    disabled={covered}
                    onChange={() => togglePick(destination.id)}
                    {...stylex.props(stylex.defaultMarker(), styles.checkboxInput)}
                  />
                  <span
                    aria-hidden="true"
                    {...stylex.props(
                      styles.checkbox,
                      checked && styles.checkboxOn,
                      covered && styles.checkboxCovered,
                    )}
                  >
                    {checked && <Check size={11} strokeWidth={3} />}
                  </span>
                </label>
              );
            })}
          </div>
        </div>
        <footer {...stylex.props(styles.sheetFooter)}>
          <button type="button" onClick={onClose} {...stylex.props(styles.outlineButton)}>
            Cancel
          </button>
          <button
            type="button"
            disabled={!trimmed || harnesses.length === 0}
            onClick={installSkill}
            {...stylex.props(styles.solidButton)}
          >
            Add skill
          </button>
        </footer>
      </section>
    </div>
  );
}

function useModalFocus<T extends HTMLElement>(onClose: () => void) {
  const dialog = useRef<HTMLElement>(null);
  const initialFocus = useRef<T>(null);

  useEffect(() => {
    const previousFocus =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    initialFocus.current?.focus();
    return () => previousFocus?.focus();
  }, []);

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      onClose();
      return;
    }
    if (event.key !== "Tab") return;
    const focusable = dialog.current?.querySelectorAll<HTMLElement>(
      "button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex='-1'])",
    );
    if (!focusable?.length) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last?.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first?.focus();
    }
  };

  return { dialog, initialFocus, onKeyDown };
}

function CompareDialog({ skillName, onClose }: { skillName: string; onClose: () => void }) {
  const {
    dialog,
    initialFocus: closeButton,
    onKeyDown,
  } = useModalFocus<HTMLButtonElement>(onClose);

  return (
    <div {...stylex.props(styles.compareBackdrop)}>
      <section
        ref={dialog}
        role="dialog"
        aria-modal="true"
        aria-label={`Compare copies of ${skillName}`}
        onKeyDown={onKeyDown}
        {...stylex.props(styles.compareDialog)}
      >
        <header {...stylex.props(styles.compareHeader)}>
          <h2 {...stylex.props(styles.sheetTitle)}>Compare copies of {skillName}</h2>
          <button
            ref={closeButton}
            type="button"
            aria-label="Close comparison"
            onClick={onClose}
            {...stylex.props(styles.iconButton)}
          >
            <X aria-hidden="true" size={15} />
          </button>
        </header>
        <div {...stylex.props(styles.comparePickers)}>
          <button type="button" {...stylex.props(styles.outlineButton, styles.comparePicker)}>
            Global · ~/.agents/skills
            <ChevronDown aria-hidden="true" size={12} />
          </button>
          <button type="button" {...stylex.props(styles.outlineButton, styles.comparePicker)}>
            agent-studio · .agents/skills
            <ChevronDown aria-hidden="true" size={12} />
          </button>
        </div>
        <div {...stylex.props(styles.diff)}>
          <div {...stylex.props(styles.diffHeader)}>
            <span>SKILL.md</span>
            <span {...stylex.props(styles.danger)}>−2</span>
            <span {...stylex.props(styles.success)}>+2</span>
          </div>
          {[
            ["1", "1", "---", "context"],
            ["2", "2", `name: ${skillName}`, "context"],
            ["3", "3", "description: Create a verified commit.", "context"],
            ["4", "4", "---", "context"],
            ["5", "5", "", "context"],
            ["6", "6", "## Before committing", "context"],
            ["7", "", "- Run npm test.", "removed"],
            ["", "7", "+ Run pnpm test.", "added"],
            ["8", "", "- Commit to the current branch.", "removed"],
            ["", "8", "+ Create a branch before committing.", "added"],
          ].map(([before, after, content, kind], index) => (
            <div
              key={index}
              {...stylex.props(
                styles.diffRow,
                kind === "removed" && styles.diffRemoved,
                kind === "added" && styles.diffAdded,
              )}
            >
              <span>{before}</span>
              <span>{after}</span>
              <code>{content}</code>
            </div>
          ))}
        </div>
      </section>
    </div>
  );
}

function Toggle({ on, label, onToggle }: { on: boolean; label: string; onToggle: () => void }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={label}
      onClick={onToggle}
      {...stylex.props(styles.switchTrack, on && styles.switchTrackOn)}
    >
      <i {...stylex.props(styles.switchKnob, on && styles.switchKnobOn)} />
    </button>
  );
}

function SkillAgents({ skill }: { skill: SkillRow }) {
  const advice = adviceFor(skill);
  const isGlobal = skill.locations.includes("Global");
  return (
    <section aria-label="Agents" {...stylex.props(styles.homeSection)}>
      <div {...stylex.props(styles.sectionTop)}>
        <h4 {...stylex.props(styles.sectionHeading)}>Agents</h4>
        <span {...stylex.props(styles.sectionMeta)}>
          {isGlobal ? "Global" : "Project"} skill list
        </span>
      </div>
      <div aria-hidden="true" {...stylex.props(styles.skillAgentRow, styles.skillAgentHead)}>
        <span />
        <span>Skill list</span>
        <span {...stylex.props(styles.end)}>Last 30 days</span>
      </div>
      {agentsOf(skill)
        .filter((agent) => !isGlobal || seenBy([skill], agent).length > 0)
        .map((agent) => {
          const cut = agent === "claude" && !fits(skill);
          const uses = usesBy(skill, agent);
          return (
            <div key={agent} {...stylex.props(styles.skillAgentRow)}>
              <AgentName agent={agent} />
              <span {...stylex.props(styles.skillAgentState, cut && styles.warning)}>
                {LISTS_SKILLS.has(agent) ? (cut ? "Name only" : "Full description") : "No estimate"}{" "}
                <small {...stylex.props(styles.skillAgentNote)}>
                  {LISTS_SKILLS.has(agent) ? "Estimate" : "Found in a folder it reads"}
                </small>
              </span>
              <span {...stylex.props(styles.number, styles.end)}>
                {uses > 0 ? plural(uses, "use") : "No uses"}
                <span {...stylex.props(styles.srOnly)}> in the last 30 days</span>
              </span>
            </div>
          );
        })}
      <p role="group" aria-label="Advice" {...stylex.props(styles.summaryCard, styles.advice)}>
        <strong {...stylex.props(styles.adviceLabel)}>{advice.label}.</strong> {advice.why}
      </p>
    </section>
  );
}

function SkillLocations({ skill, onCompare }: { skill: SkillRow; onCompare: () => void }) {
  const [offRows, setOffRows] = useState<readonly string[]>([]);
  const toggleRow = (row: string) =>
    setOffRows((current) =>
      current.includes(row) ? current.filter((item) => item !== row) : [...current, row],
    );
  const readers = agentsOf(skill).filter((agent) => agent !== "claude");
  return (
    <section aria-label="Locations" {...stylex.props(styles.homeSection)}>
      <div {...stylex.props(styles.sectionTop)}>
        <h4 {...stylex.props(styles.sectionHeading)}>Locations</h4>
        {skill.fix === "Compare" && (
          <button type="button" onClick={onCompare} {...stylex.props(styles.groupAction)}>
            Compare copies
          </button>
        )}
      </div>
      {skill.locations.map((location) => {
        const rows = [
          skill.harnesses.includes("universal") && {
            id: `${location} folder`,
            label: location === "Global" ? "Global folder" : "Project folder",
            path: `${location === "Global" ? "~/" : ""}.agents/skills/${skill.name}`,
          },
          skill.harnesses.includes("claude") && {
            id: `${location} Claude Code`,
            label: "Claude Code",
            path: `${location === "Global" ? "~/" : ""}.claude/skills/${skill.name}`,
          },
        ].filter((row) => row !== false);
        return (
          <div key={location} {...stylex.props(styles.locationGroup)}>
            <p {...stylex.props(styles.barLabel)}>
              {location === "Global" ? "Global" : `Project · ${location}`}
            </p>
            {rows.map((row) => (
              <div key={row.id} {...stylex.props(styles.locationRow)}>
                <span {...stylex.props(styles.locationMain)}>
                  {row.label === "Claude Code" ? (
                    <>
                      <span aria-hidden="true" {...stylex.props(styles.agentMark)}>
                        <AgentIcon agent="claude" size={14} />
                      </span>
                      Claude Code
                      {skill.claudeLink === "linked" && (
                        <Link2 aria-label="Linked" size={12} {...stylex.props(styles.faint)} />
                      )}
                      {skill.claudeLink === "broken" && (
                        <Link2Off
                          aria-label="Broken link"
                          size={12}
                          {...stylex.props(styles.danger)}
                        />
                      )}
                    </>
                  ) : (
                    <>
                      <Folder aria-hidden="true" size={14} {...stylex.props(styles.muted)} />
                      {row.label}
                    </>
                  )}
                  <code {...stylex.props(styles.locationPath)}>{row.path}</code>
                </span>
                <span {...stylex.props(styles.hideBelowNarrow)}>
                  {row.label !== "Claude Code" && <HarnessDiscs agents={readers} />}
                </span>
                <Toggle
                  on={!offRows.includes(row.id)}
                  label={`Turn on ${skill.name} in ${row.id}`}
                  onToggle={() => toggleRow(row.id)}
                />
              </div>
            ))}
          </div>
        );
      })}
    </section>
  );
}

function DetailScreen({
  detail,
  onBack,
  onUpdate,
  onPark,
  onCompare,
}: {
  detail: DetailState;
  onBack: () => void;
  onUpdate: () => void;
  onPark: () => void;
  onCompare: () => void;
}) {
  const { skill } = detail;
  const [invocation, setInvocation] = useState<InvocationPolicy>("Both");
  const [menuOpen, setMenuOpen] = useState(false);
  const location = skill.locations[0] ?? "Global";
  const isPlugin = skill.source.endsWith("plugin");
  const lifecycle = isPlugin
    ? "Plugin"
    : skill.method === "dotagents"
      ? "dotagents"
      : skill.method === "Copy"
        ? "Manual"
        : "skills.sh";
  const canPark = !isPlugin && skill.state !== "parked";
  return (
    <>
      <PageHeader
        parent={productMockDetailBackLabel(detail.from)}
        onParent={onBack}
        title={skill.name}
        actions={
          <>
            {skill.state === "update" && (
              <button type="button" onClick={onUpdate} {...stylex.props(styles.solidButton)}>
                Update
              </button>
            )}
            <button
              type="button"
              {...stylex.props(styles.outlineButton, styles.inlineHideBelowNarrow)}
            >
              <GitFork aria-hidden="true" size={13} />
              Fork
            </button>
            {canPark && (
              <span {...stylex.props(styles.menuWrap)}>
                <button
                  type="button"
                  aria-label="More actions"
                  aria-expanded={menuOpen}
                  onClick={() => setMenuOpen(!menuOpen)}
                  {...stylex.props(styles.outlineButton, styles.squareButton)}
                >
                  <MoreHorizontal aria-hidden="true" size={14} />
                </button>
                {menuOpen && (
                  <span {...stylex.props(styles.menu)}>
                    <button type="button" onClick={onPark} {...stylex.props(styles.menuItem)}>
                      Park
                    </button>
                  </span>
                )}
              </span>
            )}
          </>
        }
      />
      <div {...stylex.props(styles.view)}>
        <section {...stylex.props(styles.page, styles.detailLayout)}>
          <div {...stylex.props(styles.detailMain)}>
            <div {...stylex.props(styles.detailIntro)}>
              <h3 {...stylex.props(styles.detailTitle)}>{skill.name}</h3>
              <span {...stylex.props(styles.detailSource)}>{skill.source}</span>
              <p {...stylex.props(styles.detailDescription)}>{skill.description}</p>
              {skill.state === "update" && (
                <span {...stylex.props(styles.pill)}>Update available</span>
              )}
              {skill.state === "broken" && (
                <span {...stylex.props(styles.pill, styles.pillDanger)}>{skill.note}</span>
              )}
              {skill.state === "warning" && (
                <span {...stylex.props(styles.pill, styles.pillWarning)}>{skill.note}</span>
              )}
            </div>
            {canPark && <SkillAgents skill={skill} />}
            {!isPlugin && <SkillLocations skill={skill} onCompare={onCompare} />}
            <div {...stylex.props(styles.invocation)}>
              <span {...stylex.props(styles.barLabel)}>Invocation</span>
              <div {...stylex.props(styles.invocationRow)}>
                <span {...stylex.props(styles.invocationName)}>
                  <Folder aria-hidden="true" size={15} {...stylex.props(styles.muted)} />
                  {location === "Global" ? "Global folder" : "Project folder"}
                </span>
                <div
                  role="group"
                  aria-label="Invocation policy"
                  {...stylex.props(styles.segmented)}
                >
                  {(["Both", "User only", "Model only"] satisfies InvocationPolicy[]).map(
                    (label) => (
                      <button
                        key={label}
                        type="button"
                        aria-pressed={invocation === label}
                        onClick={() => setInvocation(label)}
                        {...stylex.props(styles.segment, invocation === label && styles.segmentOn)}
                      >
                        {label}
                      </button>
                    ),
                  )}
                </div>
              </div>
              <p {...stylex.props(styles.invocationNote)}>
                {invocation === "Both" &&
                  `Both: you can call /${skill.name} and the model can pick it.`}
                {invocation === "User only" && `User only: only /${skill.name} starts it.`}
                {invocation === "Model only" &&
                  `Model only: the model picks it; there is no /${skill.name} command.`}
              </p>
            </div>
          </div>

          <dl {...stylex.props(styles.rail)}>
            <dt {...stylex.props(styles.faint)}>Lifecycle</dt>
            <dd>{lifecycle === "Manual" ? "Manual · Not tracked" : `${lifecycle} · Managed`}</dd>
            <dt {...stylex.props(styles.faint)}>Skill list</dt>
            <dd>{skill.listTokens} tokens</dd>
            <dt {...stylex.props(styles.faint)}>SKILL.md</dt>
            <dd>{skill.fullTokens} tokens</dd>
            <dt {...stylex.props(styles.faint)}>Installed</dt>
            <dd>Sep 2, 2026</dd>
            <dt {...stylex.props(styles.faint)}>Modified</dt>
            <dd>Sep 3, 2026</dd>
          </dl>
        </section>
      </div>
    </>
  );
}

const UPDATABLE_NAMES = skills
  .filter((skill) => skill.state === "update")
  .map((skill) => skill.name);

const clearState = (skill: SkillRow): SkillRow => ({
  ...skill,
  state: undefined,
  why: undefined,
  note: undefined,
  fix: undefined,
});

const park = (skill: SkillRow): SkillRow => ({
  ...skill,
  state: "parked",
  note: "Parked just now",
  fix: "Unpark",
});

export function ProductMock({
  theme,
  onToggleTheme,
  initialView = "home",
  xstyle,
}: ProductMockProps) {
  const [activeView, setActiveView] = useState<ProductMockRootView>(initialView);
  const [detail, setDetail] = useState<DetailState | null>(null);
  const [installOpen, setInstallOpen] = useState(false);
  const [skillsFilter, setSkillsFilter] = useState<SkillsFilter>("all");
  const [agent, setAgent] = useState<AgentId>("claude");
  const [agentTab, setAgentTab] = useState<AgentTab>("sees");
  const [compareSkill, setCompareSkill] = useState<string | null>(null);
  const [library, setLibrary] = useState<readonly SkillRow[]>(() => [...skills, ...initialParked]);
  const rows = library.filter((skill) => skill.state !== "parked");
  const parked = library.filter((skill) => skill.state === "parked");
  const changeSkills = (names: readonly string[], change: (skill: SkillRow) => SkillRow) => {
    setLibrary((current) =>
      current.map((skill) => (names.includes(skill.name) ? change(skill) : skill)),
    );
    setDetail((current) =>
      current && names.includes(current.skill.name)
        ? { ...current, skill: change(current.skill) }
        : current,
    );
  };
  const navigate = (view: ProductMockRootView) => {
    setActiveView(view);
    setSkillsFilter("all");
    setAgentTab("sees");
    setDetail(null);
    setInstallOpen(false);
    setCompareSkill(null);
  };
  const updateAll = () => changeSkills(UPDATABLE_NAMES, clearState);
  const openSkill = (skill: SkillRow) => {
    setDetail({ skill, from: activeView });
    setInstallOpen(false);
    setCompareSkill(null);
  };
  const fixSkill = (skill: SkillRow) => {
    if (skill.fix === "Compare") setCompareSkill(skill.name);
    else if (skill.fix === "Update" || skill.fix === "Unpark")
      changeSkills([skill.name], clearState);
    else openSkill(skill);
  };
  return (
    <div
      role="region"
      aria-label="Interactive Skill Studio product preview"
      {...stylex.props(styles.window, theme === "light" && productDemoLightTheme, xstyle)}
    >
      <Sidebar
        activeView={activeView}
        parkedCount={parked.length}
        onNavigate={navigate}
        onAddSkill={() => {
          setInstallOpen(true);
          setCompareSkill(null);
        }}
        theme={theme}
        onToggleTheme={onToggleTheme}
      />
      <div {...stylex.props(styles.contentColumn)}>
        <div {...stylex.props(styles.dragStrip, styles.contentStrip)} />
        <main
          key={detail ? `detail-${detail.skill.name}` : activeView}
          {...stylex.props(styles.panel)}
        >
          {detail ? (
            <DetailScreen
              detail={detail}
              onBack={() => setDetail(null)}
              onUpdate={() => changeSkills([detail.skill.name], clearState)}
              onPark={() => {
                changeSkills([detail.skill.name], park);
                navigate("parked");
              }}
              onCompare={() => setCompareSkill(detail.skill.name)}
            />
          ) : activeView === "home" ? (
            <HomeScreen
              rows={rows}
              onOpenSkill={openSkill}
              onShowSkills={(show) => {
                navigate("skills");
                setSkillsFilter(show);
              }}
              onShowActivity={() => navigate("activity")}
              onOpenAgent={(picked) => {
                setAgent(picked);
                navigate("agents");
              }}
            />
          ) : activeView === "skills" ? (
            <SkillsScreen
              rows={rows}
              show={skillsFilter}
              onShow={setSkillsFilter}
              onOpenSkill={openSkill}
              onFix={fixSkill}
              onUpdateAll={updateAll}
            />
          ) : activeView === "plugins" ? (
            <PluginsScreen onOpenSkill={openSkill} />
          ) : activeView === "packs" ? (
            <PacksScreen />
          ) : activeView === "agents" ? (
            <AgentsScreen
              rows={rows}
              agent={agent}
              tab={agentTab}
              onPickTab={setAgentTab}
              onPickAgent={setAgent}
              onOpenSkill={openSkill}
            />
          ) : activeView === "activity" ? (
            <ActivityScreen rows={rows} onOpenSkill={openSkill} />
          ) : (
            <ParkedScreen parked={parked} onOpenSkill={openSkill} onFix={fixSkill} />
          )}
        </main>
      </div>
      {installOpen && (
        <AddSkillSheet
          onClose={() => setInstallOpen(false)}
          onInstall={(skill) => {
            setActiveView("skills");
            setDetail({ skill, from: "skills" });
            setInstallOpen(false);
          }}
        />
      )}
      {compareSkill && (
        <CompareDialog skillName={compareSkill} onClose={() => setCompareSkill(null)} />
      )}
    </div>
  );
}

const MOBILE = "@media (max-width: 680px)";
// The panel width follows the hero column, not the viewport, so rows, toolbars and the lane
// card use container queries against the panel.
const PANEL_BELOW_WIDE = "@container (max-width: 759px)";
const PANEL_BELOW_MEDIUM = "@container (max-width: 619px)";
const PANEL_BELOW_NARROW = "@container (max-width: 459px)";
const PANEL_MEDIUM_ONLY = "@container (min-width: 460px) and (max-width: 619px)";

const fontStack = "-apple-system, BlinkMacSystemFont, 'SF Pro Text', 'Segoe UI', sans-serif";
const monoStack = "ui-monospace, SFMono-Regular, Menlo, monospace";

const styles = stylex.create({
  window: {
    backgroundColor: tokens.surface,
    borderColor: tokens.border,
    borderRadius: 10,
    borderStyle: "solid",
    borderWidth: 1,
    boxShadow: "0 2px 5px oklch(0 0 0 / .22), 0 20px 55px oklch(0 0 0 / .34)",
    color: tokens.text,
    display: "flex",
    fontFamily: fontStack,
    fontSize: 13,
    height: 600,
    isolation: "isolate",
    overflow: "hidden",
    position: "relative",
    WebkitFontSmoothing: "antialiased",
    width: "100%",
    [MOBILE]: { borderRadius: "min(3vw, 10px)", flexDirection: "column", height: 540 },
  },

  // Shell
  sidebar: {
    display: "flex",
    flexDirection: "column",
    flexShrink: 0,
    width: 220,
    [MOBILE]: {
      alignItems: "center",
      flexDirection: "row",
      gap: 4,
      paddingInline: 6,
      width: "100%",
    },
  },
  dragStrip: { alignItems: "center", display: "flex", flexShrink: 0, height: 36 },
  contentStrip: { [MOBILE]: { display: "none" } },
  traffic: { display: "flex", gap: 8, paddingInline: 14, [MOBILE]: { display: "none" } },
  trafficDot: {
    backgroundColor: tokens.strongBorder,
    borderRadius: "50%",
    display: "block",
    height: 12,
    width: 12,
  },
  sidebarTitleRow: {
    alignItems: "center",
    display: "flex",
    height: 40,
    justifyContent: "space-between",
    paddingInline: "14px 8px",
    [MOBILE]: { display: "none" },
  },
  sidebarTitle: { fontSize: 12, fontWeight: 600 },
  sidebarTitleActions: { display: "flex", gap: 2 },
  iconButton: {
    alignItems: "center",
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderRadius: 4,
    borderWidth: 0,
    color: { default: tokens.faint, ":hover": tokens.text },
    cursor: "pointer",
    display: "inline-flex",
    flexShrink: 0,
    height: 24,
    justifyContent: "center",
    padding: 0,
    transition: "background-color 150ms ease-out, color 150ms ease-out",
    width: 24,
  },
  productNav: {
    display: "flex",
    flexDirection: "column",
    gap: 1,
    paddingInline: 8,
    [MOBILE]: { flex: 1, flexDirection: "row", gap: 2, minWidth: 0, paddingInline: 0 },
  },
  navGap: {
    display: "flex",
    flexDirection: "column",
    paddingTop: 12,
    [MOBILE]: { display: "contents" },
  },
  navItem: {
    alignItems: "center",
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderRadius: 4,
    borderWidth: 0,
    color: { default: tokens.muted, ":hover": tokens.text },
    cursor: "pointer",
    display: "grid",
    fontSize: 13,
    gap: 8,
    gridTemplateColumns: "14px 1fr auto",
    height: 26,
    paddingInline: 8,
    textAlign: "left",
    transition: "background-color 150ms ease-out, color 150ms ease-out",
    ":active": { transform: "scale(.97)" },
    [MOBILE]: {
      display: "flex",
      flex: 1,
      fontSize: 12,
      gap: 5,
      height: 40,
      justifyContent: "center",
      minWidth: 0,
      paddingInline: 4,
    },
  },
  navIcon: { flexShrink: 0 },
  navLabelCollapsible: { display: { default: "inline", [MOBILE]: "none" } },
  navItemActive: {
    backgroundColor: tokens.active,
    color: tokens.text,
    // On a phone only the active item shows its label, so it takes the width the label needs.
    [MOBILE]: { flex: "0 0 auto", paddingInline: 8 },
  },
  navCount: {
    color: tokens.faint,
    fontSize: 11,
    fontVariantNumeric: "tabular-nums",
    [MOBILE]: { display: "none" },
  },
  sidebarFooter: {
    alignItems: "center",
    display: "flex",
    justifyContent: "space-between",
    marginTop: "auto",
    padding: "8px 8px 10px",
    [MOBILE]: { marginTop: 0, padding: 0 },
  },
  syncButton: {
    alignItems: "center",
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderRadius: 4,
    borderWidth: 0,
    color: { default: tokens.muted, ":hover": tokens.text },
    cursor: "pointer",
    display: "flex",
    fontSize: 12,
    gap: 6,
    height: 24,
    paddingInline: 6,
    [MOBILE]: { display: "none" },
  },
  footerActions: { display: "flex", gap: 2 },
  footerOnlyDesktop: { [MOBILE]: { display: "none" } },
  themeButton: { [MOBILE]: { height: 32, width: 32 } },
  contentColumn: {
    display: "flex",
    flex: 1,
    flexDirection: "column",
    minHeight: 0,
    minWidth: 0,
    paddingBottom: 8,
    paddingRight: 8,
    [MOBILE]: { paddingInline: 6, paddingBottom: 6 },
  },
  panel: {
    animationDuration: "190ms",
    animationName: viewEnter,
    animationTimingFunction: "cubic-bezier(.16,1,.3,1)",
    backgroundColor: tokens.background,
    borderColor: tokens.border,
    borderRadius: 6,
    borderStyle: "solid",
    borderWidth: 1,
    containerType: "inline-size",
    display: "flex",
    flex: 1,
    flexDirection: "column",
    minHeight: 0,
    overflow: "hidden",
    "@media (prefers-reduced-motion: reduce)": { animationName: "none" },
  },

  // Page header and toolbar (PageShell)
  pageHeader: {
    alignItems: "center",
    borderBottomColor: tokens.subtleBorder,
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
    display: "flex",
    flexShrink: 0,
    gap: 8,
    height: 40,
    minWidth: 0,
    paddingInline: 16,
    [MOBILE]: { paddingInline: 12 },
  },
  crumbs: {
    alignItems: "center",
    display: "flex",
    flexShrink: 0,
    fontSize: 12,
    fontWeight: 500,
    gap: 6,
    margin: 0,
    maxWidth: "60%",
    minWidth: 0,
  },
  crumbParent: {
    backgroundColor: "transparent",
    borderWidth: 0,
    color: { default: tokens.faint, ":hover": tokens.text },
    cursor: "pointer",
    fontSize: 12,
    padding: 0,
  },
  crumbChevron: { color: tokens.ghost, flexShrink: 0 },
  crumbTitle: { overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" },
  crumbSubtitle: {
    color: tokens.faint,
    fontSize: 12,
    minWidth: 0,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  headerActions: { alignItems: "center", display: "flex", gap: 6, marginLeft: "auto" },
  toolbar: {
    alignItems: "center",
    borderBottomColor: tokens.subtleBorder,
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
    display: "flex",
    flexShrink: 0,
    gap: 8,
    height: 44,
    paddingInline: 16,
    [MOBILE]: { paddingInline: 12 },
  },
  toolbarEnd: { alignItems: "center", display: "flex", gap: 8, marginLeft: "auto" },
  toolbarCount: { color: tokens.faint, fontSize: 12, whiteSpace: "nowrap" },
  filterInput: {
    alignItems: "center",
    borderColor: { default: tokens.border, ":focus-within": tokens.accent },
    borderRadius: 4,
    borderStyle: "solid",
    borderWidth: 1,
    color: tokens.faint,
    display: "flex",
    flex: "0 1 190px",
    gap: 6,
    height: 28,
    minWidth: 0,
    paddingInline: 8,
  },
  input: {
    backgroundColor: "transparent",
    borderWidth: 0,
    color: tokens.text,
    fontSize: 13,
    minWidth: 0,
    outline: "none",
    padding: 0,
    width: "100%",
    "::placeholder": { color: tokens.faint },
    [MOBILE]: { fontSize: 16 },
    // iOS zooms the page on a focused field under 16px, also on a wide tablet.
    "@media (pointer: coarse)": { fontSize: 16 },
  },
  segmented: {
    alignSelf: "flex-start",
    borderColor: tokens.border,
    borderRadius: 4,
    borderStyle: "solid",
    borderWidth: 1,
    display: "inline-flex",
    flexShrink: 0,
    overflow: "hidden",
  },
  segmentedInBar: { alignSelf: "center" },
  segment: {
    alignItems: "center",
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderColor: tokens.border,
    borderStyle: "solid",
    borderWidth: 0,
    borderLeftWidth: { default: 1, ":first-child": 0 },
    color: { default: tokens.muted, ":hover": tokens.text },
    cursor: "pointer",
    display: "inline-flex",
    fontSize: 12,
    gap: 4,
    height: 26,
    paddingInline: 10,
    whiteSpace: "nowrap",
  },
  // Makes a 28px control 40px tall to the pointer. Only for controls with no control above or
  // below them.
  hitArea: {
    position: "relative",
    "::before": { content: '""', inset: "-6px 0", position: "absolute" },
  },
  segmentOn: { backgroundColor: tokens.active, color: tokens.text, fontWeight: 500 },
  outlineButton: {
    alignItems: "center",
    backgroundColor: { default: "transparent", ":hover:not(:disabled)": tokens.hover },
    borderColor: tokens.border,
    borderRadius: 4,
    borderStyle: "solid",
    borderWidth: 1,
    color: tokens.text,
    cursor: { default: "pointer", ":disabled": "default" },
    display: "inline-flex",
    flexShrink: 0,
    fontSize: 12,
    gap: 6,
    height: 28,
    opacity: { default: 1, ":disabled": 0.45 },
    paddingInline: 10,
    whiteSpace: "nowrap",
  },
  squareButton: { justifyContent: "center", paddingInline: 0, width: 28 },
  solidButton: {
    alignItems: "center",
    backgroundColor: { default: tokens.accentSolid, ":hover": tokens.accentSolidHover },
    borderRadius: 4,
    borderWidth: 0,
    color: "oklch(1 0 0)",
    cursor: { default: "pointer", ":disabled": "default" },
    display: "inline-flex",
    flexShrink: 0,
    fontSize: 12,
    fontWeight: 500,
    height: 28,
    opacity: { default: 1, ":disabled": 0.45 },
    paddingInline: 12,
    ":active": { transform: "scale(.97)" },
  },

  // Page body
  view: {
    flex: 1,
    minHeight: 0,
    overflow: "auto",
    scrollbarWidth: "none",
    "::-webkit-scrollbar": { display: "none" },
  },
  page: {
    display: "flex",
    flexDirection: "column",
    gap: 20,
    marginInline: "auto",
    maxWidth: 1200,
    padding: "20px 24px 28px",
    [MOBILE]: { gap: 14, padding: "14px 10px 20px" },
  },
  caption: {
    color: tokens.faint,
    fontSize: 11,
    letterSpacing: "0.06em",
    textTransform: "uppercase",
  },
  truncate: { minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" },
  number: { color: tokens.muted, fontSize: 12, fontVariantNumeric: "tabular-nums" },
  empty: { color: tokens.faint, fontSize: 13, margin: 0, padding: 16, textAlign: "center" },
  danger: { color: tokens.danger },
  warning: { color: tokens.warning },
  accent: { color: tokens.accent },
  success: { color: "oklch(0.696 0.149 162.48)" },
  muted: { color: tokens.muted },
  faint: { color: tokens.faint },
  inlineHideBelowWide: { display: { default: "inline-flex", [PANEL_BELOW_WIDE]: "none" } },
  inlineHideBelowMedium: { display: { default: "inline-flex", [PANEL_BELOW_MEDIUM]: "none" } },
  inlineHideBelowNarrow: { display: { default: "inline-flex", [PANEL_BELOW_NARROW]: "none" } },
  hideBelowNarrow: { display: { default: null, [PANEL_BELOW_NARROW]: "none" } },

  // Home
  homeCard: {
    backgroundColor: tokens.elevated,
    borderColor: tokens.subtleBorder,
    borderRadius: 8,
    borderStyle: "solid",
    borderWidth: 1,
  },
  homeCardTop: {
    alignItems: "center",
    display: "flex",
    flexWrap: "wrap",
    gap: "8px 16px",
    justifyContent: "space-between",
    padding: "10px 14px",
  },
  homeCounts: {
    display: "flex",
    flexWrap: "wrap",
    gap: { default: 8, [PANEL_BELOW_NARROW]: 0 },
    marginLeft: -8,
  },
  homeCount: {
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderRadius: 4,
    borderWidth: 0,
    color: tokens.muted,
    cursor: "pointer",
    fontSize: 13,
    padding: "2px 8px",
    [MOBILE]: { fontSize: 12, paddingInline: "8px 3px" },
  },
  homeCountValue: {
    color: tokens.text,
    fontSize: 22,
    fontVariantNumeric: "tabular-nums",
    fontWeight: 600,
    letterSpacing: "-0.02em",
    lineHeight: 1.2,
    marginRight: 2,
    [MOBILE]: { fontSize: 18 },
  },
  splitButton: { display: "inline-flex", gap: 1 },
  splitMain: { borderEndEndRadius: 0, borderStartEndRadius: 0, gap: 6 },
  splitMenu: {
    borderEndStartRadius: 0,
    borderStartStartRadius: 0,
    justifyContent: "center",
    paddingInline: 0,
    width: 26,
  },
  homePrompt: {
    backgroundColor: tokens.background,
    borderColor: tokens.subtleBorder,
    borderRadius: 6,
    borderStyle: "solid",
    borderWidth: 1,
    display: "flex",
    flexDirection: "column",
    fontFamily: monoStack,
    fontSize: 12,
    gap: 4,
    lineHeight: 1.5,
    marginBottom: 14,
    marginInline: 14,
    padding: "10px 12px",
  },
  homePromptLine: { margin: 0 },
  homeNeeds: {
    borderTopColor: tokens.subtleBorder,
    borderTopStyle: "solid",
    borderTopWidth: 1,
    padding: 6,
  },
  homeNeed: {
    alignItems: "center",
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderRadius: 4,
    borderWidth: 0,
    color: tokens.text,
    columnGap: 12,
    cursor: "pointer",
    display: "grid",
    fontSize: 13,
    gridTemplateColumns: {
      default: "14px 136px minmax(0,1fr)",
      [PANEL_BELOW_NARROW]: "14px minmax(0,1fr) minmax(0,1fr)",
    },
    height: 30,
    paddingInline: 8,
    textAlign: "left",
    width: "100%",
  },
  homeNeedWhy: { color: tokens.muted, fontSize: 12 },
  homeCardFoot: {
    alignItems: "center",
    borderTopColor: tokens.subtleBorder,
    borderTopStyle: "solid",
    borderTopWidth: 1,
    display: "flex",
    gap: 12,
    justifyContent: "space-between",
    paddingBlock: 4,
    paddingInline: "14px 6px",
  },
  homeCheck: { alignItems: "center", color: tokens.faint, display: "flex", fontSize: 11, gap: 4 },
  quietButton: {
    alignItems: "center",
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderRadius: 4,
    borderWidth: 0,
    color: { default: tokens.muted, ":hover": tokens.text },
    cursor: "pointer",
    display: "inline-flex",
    fontSize: 12,
    gap: 6,
    height: 26,
    marginInline: "-8px 0",
    paddingInline: 8,
    position: "relative",
    whiteSpace: "nowrap",
    "::before": { content: '""', inset: "-4px 0", position: "absolute" },
  },
  homeColumns: {
    columnGap: 40,
    display: "grid",
    gridTemplateColumns: { default: "minmax(0,1fr) minmax(0,1fr)", [PANEL_BELOW_MEDIUM]: "1fr" },
    rowGap: 24,
  },
  homeSection: { display: "flex", flexDirection: "column", minWidth: 0 },
  sectionHeading: { fontSize: 14, fontWeight: 600, lineHeight: "20px", margin: "0 0 8px" },
  sectionTop: {
    alignItems: "baseline",
    display: "flex",
    gap: 12,
    justifyContent: "space-between",
  },
  sectionMeta: {
    alignItems: "baseline",
    color: tokens.faint,
    display: "inline-flex",
    flexShrink: 0,
    fontSize: 12,
    fontVariantNumeric: "tabular-nums",
    gap: 16,
  },
  end: { textAlign: "right" },
  srOnly: {
    clipPath: "inset(50%)",
    height: 1,
    overflow: "hidden",
    position: "absolute",
    whiteSpace: "nowrap",
    width: 1,
  },
  hideBelowMedium: { display: { default: null, [PANEL_BELOW_MEDIUM]: "none" } },
  weekButton: {
    alignItems: "flex-end",
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderRadius: 4,
    borderWidth: 0,
    color: tokens.text,
    cursor: "pointer",
    display: "flex",
    fontSize: 13,
    justifyContent: "space-between",
    marginBottom: 6,
    marginInline: -8,
    padding: "4px 8px",
    textAlign: "left",
  },
  weekBars: { alignItems: "flex-end", display: "flex", gap: 4 },
  weekDay: {
    alignItems: "center",
    display: "flex",
    flexDirection: "column",
    fontSize: 10,
    gap: 3,
    lineHeight: 1,
  },
  weekBar: {
    backgroundColor: `color-mix(in oklch, ${tokens.accent} 40%, transparent)`,
    borderRadius: 2,
    display: "block",
    width: 11,
  },
  weekBarToday: { backgroundColor: tokens.accent },
  homeRow: {
    alignItems: "center",
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderRadius: 4,
    borderWidth: 0,
    color: tokens.text,
    columnGap: 12,
    cursor: "pointer",
    display: "grid",
    fontSize: 13,
    minHeight: 30,
    marginInline: -8,
    paddingBlock: 0,
    paddingInline: 8,
    textAlign: "left",
  },
  weekRow: { gridTemplateColumns: "minmax(0,1fr) 64px 24px" },
  agentRow: { gridTemplateColumns: "108px minmax(0,1fr) 24px" },
  agentName: {
    alignItems: "center",
    display: "inline-flex",
    gap: 8,
    minWidth: 0,
    whiteSpace: "nowrap",
  },
  agentMark: { color: tokens.muted, display: "inline-flex" },
  agentSees: {
    color: tokens.muted,
    display: "flex",
    flexWrap: "wrap",
    fontSize: 12,
    gap: "0 10px",
  },

  // Bars of uses: Home, Agents, Activity
  barRow: {
    alignItems: "center",
    columnGap: 12,
    display: "grid",
    fontSize: 13,
    gridTemplateColumns: "136px minmax(0,1fr) 32px",
    minHeight: 27,
  },
  skillBarRow: {
    gridTemplateColumns: {
      default: "minmax(0,1fr) auto 56px 28px 40px",
      [PANEL_BELOW_NARROW]: "minmax(0,1fr) auto 28px 40px",
    },
  },
  barName: {
    backgroundColor: "transparent",
    borderWidth: 0,
    color: tokens.text,
    display: "flex",
    fontSize: 13,
    minWidth: 0,
    overflow: "hidden",
    padding: 0,
    textAlign: "left",
    whiteSpace: "nowrap",
    ":is(button)": { cursor: "pointer" },
    ":is(button):hover": { textDecoration: "underline" },
  },
  barAgents: { color: tokens.faint, display: "inline-flex", gap: 5 },
  barWhen: {
    color: tokens.faint,
    display: { default: "block", [PANEL_BELOW_NARROW]: "none" },
    fontSize: 12,
    textAlign: "right",
    whiteSpace: "nowrap",
  },
  barTrack: {
    backgroundColor: tokens.raised,
    borderRadius: 2,
    display: "block",
    height: 4,
    overflow: "hidden",
  },
  barTrackClear: { backgroundColor: "transparent" },
  barFill: { backgroundColor: tokens.accent, borderRadius: 2, display: "block", height: "100%" },
  barFillSoft: { backgroundColor: `color-mix(in oklch, ${tokens.accent} 40%, transparent)` },
  barLabel: { color: tokens.faint, fontSize: 12, margin: "0 0 4px" },

  // Agents
  picker: {
    outline: { default: "none", ":focus-within": `2px solid ${tokens.accent}` },
    position: "relative",
  },
  pickerSelect: {
    borderWidth: 0,
    cursor: "pointer",
    fontSize: 16,
    inset: 0,
    opacity: 0,
    position: "absolute",
    width: "100%",
  },
  pageTabs: { alignItems: "stretch", gap: 20, height: 36 },
  pageTab: {
    backgroundColor: "transparent",
    borderBottomColor: "transparent",
    borderBottomStyle: "solid",
    borderBottomWidth: 2,
    borderWidth: 0,
    color: { default: tokens.faint, ":hover": tokens.text },
    cursor: "pointer",
    fontSize: 13,
    fontWeight: 500,
    padding: 0,
  },
  pageTabOn: { borderBottomColor: tokens.text, color: tokens.text },
  pageNote: {
    color: tokens.faint,
    fontSize: 12,
    lineHeight: 1.5,
    margin: 0,
    textWrap: "pretty",
  },
  pageRoomy: { gap: 28, [MOBILE]: { gap: 24 } },
  summaryCard: {
    backgroundColor: tokens.elevated,
    borderColor: tokens.subtleBorder,
    borderRadius: 8,
    borderStyle: "solid",
    borderWidth: 1,
    padding: 14,
  },
  summaryLine: { color: tokens.muted, fontSize: 13, margin: 0 },
  summaryNote: { color: tokens.muted, fontSize: 12, margin: "10px 0 0" },
  fitBar: {
    borderRadius: 4,
    display: "flex",
    gap: 1,
    height: 8,
    marginTop: 12,
    overflow: "hidden",
  },
  fitFull: { backgroundColor: tokens.accent },
  fitNameOnly: { backgroundColor: `color-mix(in oklch, ${tokens.warning} 45%, transparent)` },
  fitLegend: {
    color: tokens.muted,
    display: "flex",
    flexWrap: "wrap",
    fontSize: 12,
    gap: "4px 16px",
    marginTop: 8,
  },
  fitLegendItem: { alignItems: "center", display: "inline-flex", gap: 6 },
  fitDot: { borderRadius: "50%", display: "block", height: 8, width: 8 },
  fitCount: { color: tokens.text, fontWeight: 400 },
  settingRow: {
    alignItems: "center",
    borderTopColor: tokens.subtleBorder,
    borderTopStyle: "solid",
    borderTopWidth: 1,
    columnGap: 12,
    display: "grid",
    gridTemplateColumns: "minmax(0,1fr) minmax(0,1fr) auto",
    paddingBlock: 10,
  },
  settingCell: {
    display: "flex",
    flexDirection: "column",
    fontSize: 12,
    fontWeight: 500,
    gap: 2,
    minWidth: 0,
  },
  settingKey: {
    color: tokens.faint,
    fontFamily: monoStack,
    fontSize: 11,
    fontWeight: 400,
    overflow: "hidden",
    textOverflow: "ellipsis",
  },
  settingSource: { fontFamily: "inherit" },
  cutRow: {
    alignItems: "center",
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderColor: tokens.subtleBorder,
    borderStyle: "solid",
    borderWidth: "0 0 1px",
    color: tokens.text,
    columnGap: 12,
    cursor: "pointer",
    display: "grid",
    fontSize: 13,
    gridTemplateColumns: "minmax(0,1fr) auto 64px",
    height: 34,
    padding: 0,
    textAlign: "left",
  },
  box: {
    borderColor: tokens.subtleBorder,
    borderRadius: 6,
    borderStyle: "solid",
    borderWidth: 1,
    display: "flex",
    flexDirection: "column",
    gap: 8,
    padding: 14,
  },
  boxTitle: { fontSize: 13, fontWeight: 500, margin: 0 },
  budgetForm: { alignItems: "center", display: "flex", flexWrap: "wrap", gap: 8 },
  budgetLabel: { color: tokens.muted, fontSize: 12 },
  budgetInput: { flex: "0 0 112px" },
  // The line keeps its height before the first Compare, so the result moves nothing.
  budgetResult: { color: tokens.muted, fontSize: 12, margin: 0, minHeight: 18 },
  plainList: { listStyle: "none", margin: 0, padding: 0 },
  findingRow: {
    borderTopColor: tokens.subtleBorder,
    borderTopStyle: "solid",
    borderTopWidth: 1,
    columnGap: 12,
    display: "grid",
    fontSize: 13,
    gridTemplateColumns: "minmax(0,1fr) auto",
    paddingBlock: 8,
    rowGap: 2,
  },
  findingFlags: {
    color: tokens.muted,
    fontSize: 12,
    textAlign: "right",
    [PANEL_BELOW_NARROW]: { gridColumn: "1 / -1", textAlign: "left" },
  },
  findingMeta: { color: tokens.faint, fontSize: 12, gridColumn: "1 / -1" },

  // Activity
  activityLayout: {
    alignItems: "start",
    display: "grid",
    gap: 32,
    gridTemplateColumns: {
      default: "minmax(0,1fr) minmax(0,1fr)",
      [PANEL_BELOW_MEDIUM]: "minmax(0,1fr)",
    },
  },
  activityColumn: { display: "flex", flexDirection: "column", gap: 24, minWidth: 0 },
  calendar: { display: "grid", gap: 3, gridTemplateColumns: "repeat(7, minmax(0,1fr))" },
  calendarHead: { color: tokens.faint, fontSize: 11, paddingBottom: 2, paddingLeft: 4 },
  calendarDay: {
    borderRadius: 3,
    fontSize: 11,
    height: 26,
    lineHeight: "26px",
    overflow: "hidden",
    paddingLeft: 6,
    whiteSpace: "nowrap",
    [PANEL_BELOW_WIDE]: { fontSize: 10, paddingLeft: 3 },
  },
  calendarToday: { fontWeight: 600 },
  heat1: { backgroundColor: `color-mix(in oklch, ${tokens.accent} 16%, ${tokens.raised})` },
  heat2: { backgroundColor: `color-mix(in oklch, ${tokens.accent} 30%, ${tokens.raised})` },
  heat3: { backgroundColor: `color-mix(in oklch, ${tokens.accent} 44%, ${tokens.raised})` },
  heat4: { backgroundColor: `color-mix(in oklch, ${tokens.accent} 58%, ${tokens.raised})` },
  heatLegend: {
    alignItems: "center",
    color: tokens.faint,
    display: "flex",
    fontSize: 11,
    gap: 4,
    justifyContent: "flex-end",
    marginTop: 6,
  },
  legendCell: { borderRadius: 2, display: "block", height: 9, width: 12 },

  // A skill's page: its agents and its menu
  skillAgentRow: {
    alignItems: "center",
    columnGap: 12,
    display: "grid",
    fontSize: 13,
    gridTemplateColumns: "112px minmax(0,1fr) auto",
    minHeight: 28,
  },
  skillAgentHead: { color: tokens.faint, fontSize: 11, minHeight: 20 },
  skillAgentState: {
    color: tokens.muted,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  skillAgentNote: {
    color: tokens.faint,
    fontSize: 11,
    [PANEL_BELOW_NARROW]: { display: "none" },
  },
  advice: { color: tokens.muted, fontSize: 13, lineHeight: 1.5, margin: "8px 0 0" },
  adviceLabel: { color: tokens.text, fontWeight: 500 },
  menuWrap: { display: "inline-flex", position: "relative" },
  menu: {
    backgroundColor: tokens.elevated,
    borderColor: tokens.border,
    borderRadius: 6,
    borderStyle: "solid",
    borderWidth: 1,
    boxShadow: "0 8px 24px oklch(0 0 0 / .24)",
    display: "flex",
    flexDirection: "column",
    padding: 4,
    position: "absolute",
    right: 0,
    top: 32,
    width: 160,
    zIndex: 4,
  },
  menuItem: {
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderRadius: 4,
    borderWidth: 0,
    color: tokens.text,
    cursor: "pointer",
    fontSize: 13,
    height: 28,
    paddingInline: 8,
    textAlign: "left",
  },

  // Skill list
  groups: { display: "flex", flexDirection: "column" },
  group: { display: "flex", flexDirection: "column" },
  groupHead: {
    alignItems: "center",
    backgroundColor: tokens.surface,
    borderRadius: 4,
    display: "flex",
    gap: 8,
    height: 28,
    paddingInline: 12,
    [MOBILE]: { paddingInline: 8 },
  },
  groupToggle: {
    alignItems: "center",
    backgroundColor: "transparent",
    borderWidth: 0,
    color: tokens.muted,
    cursor: "pointer",
    display: "flex",
    flex: 1,
    fontSize: 12,
    fontWeight: 500,
    gap: 8,
    height: "100%",
    minWidth: 0,
    padding: 0,
    textAlign: "left",
  },
  groupChevron: {
    color: tokens.faint,
    flexShrink: 0,
    transition: "transform 150ms ease-out",
    "@media (prefers-reduced-motion: reduce)": { transition: "none" },
  },
  groupChevronClosed: { transform: "rotate(-90deg)" },
  groupCount: { color: tokens.faint, fontVariantNumeric: "tabular-nums", fontWeight: 400 },
  groupAction: {
    backgroundColor: "transparent",
    borderWidth: 0,
    color: { default: tokens.accent, ":hover": tokens.accentHover },
    cursor: "pointer",
    fontSize: 12,
    padding: 0,
  },
  row: {
    alignItems: "center",
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderBottomColor: tokens.subtleBorder,
    borderBottomStyle: "solid",
    borderBottomWidth: { default: 1, ":last-child": 0 },
    columnGap: 12,
    display: "grid",
    gridTemplateColumns: {
      default: "14px minmax(0,1fr) 112px 108px minmax(0,1.1fr) 64px",
      [PANEL_MEDIUM_ONLY]: "14px minmax(0,1fr) 84px minmax(0,1fr) 64px",
      [PANEL_BELOW_NARROW]: "14px minmax(0,1fr) 64px",
    },
    height: 32,
    minWidth: 0,
    paddingInline: 12,
    position: "relative",
    [MOBILE]: { columnGap: 8, paddingInline: 8 },
  },
  rowSlot: { alignItems: "center", display: "flex" },
  rowName: {
    backgroundColor: "transparent",
    borderWidth: 0,
    color: tokens.text,
    cursor: "pointer",
    display: "flex",
    fontSize: 13,
    minWidth: 0,
    padding: 0,
    textAlign: "left",
    "::after": { content: '""', inset: 0, position: "absolute" },
  },
  locationCell: {
    alignItems: "center",
    color: tokens.muted,
    display: { default: "flex", [PANEL_BELOW_MEDIUM]: "none" },
    fontSize: 12,
    gap: 6,
    minWidth: 0,
  },
  locationChip: { alignItems: "center", display: "inline-flex", gap: 4, minWidth: 0 },
  discs: { alignItems: "center", display: "inline-flex" },
  disc: {
    alignItems: "center",
    backgroundColor: tokens.surface,
    borderRadius: "50%",
    boxShadow: `0 0 0 2px ${tokens.background}`,
    color: tokens.text,
    display: "inline-flex",
    flexShrink: 0,
    height: 20,
    justifyContent: "center",
    position: "relative",
    width: 20,
  },
  discOverlap: { marginLeft: -4 },
  discBadge: {
    alignItems: "center",
    backgroundColor: tokens.background,
    borderRadius: "50%",
    bottom: -3,
    display: "inline-flex",
    height: 10,
    justifyContent: "center",
    position: "absolute",
    right: -3,
    width: 10,
  },
  discOverflow: { color: tokens.faint, fontSize: 11, marginLeft: 4 },
  noteCell: {
    alignItems: "center",
    display: { default: "flex", [PANEL_BELOW_NARROW]: "none" },
    gap: 10,
    minWidth: 0,
  },
  noteText: {
    color: tokens.muted,
    flex: 1,
    fontSize: 12,
    minWidth: 0,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  fixCell: { display: "flex", justifyContent: "flex-end", position: "relative", zIndex: 1 },
  fixButton: {
    backgroundColor: { default: "transparent", ":hover": tokens.raised },
    borderRadius: 4,
    borderWidth: 0,
    color: { default: tokens.muted, ":hover": tokens.text },
    cursor: "pointer",
    fontSize: 12,
    height: 24,
    paddingInline: 8,
    position: "relative",
    transition: "background-color 150ms ease-out, color 150ms ease-out",
    ":active": { transform: "scale(.97)" },
    "::before": { content: '""', inset: "-4px -4px", position: "absolute" },
  },

  // Packs
  packAdd: { display: "flex", flex: "1 1 auto", gap: 8, minWidth: 0 },
  packList: { listStyle: "none", margin: 0, padding: 0 },
  packSummary: { color: tokens.muted, fontSize: 12, margin: 0, paddingInline: 12 },
  packRow: {
    alignItems: "center",
    borderBottomColor: tokens.subtleBorder,
    borderBottomStyle: "solid",
    borderBottomWidth: { default: 1, ":last-child": 0 },
    columnGap: 12,
    display: "grid",
    fontSize: 13,
    gridTemplateColumns: {
      default: "minmax(0,1fr) 72px minmax(0,1.4fr) 200px",
      [PANEL_BELOW_NARROW]: "minmax(0,1fr) auto",
    },
    height: 40,
    paddingInline: 12,
  },
  packActions: { display: "flex", gap: 6, justifyContent: "flex-end" },
  packButton: { height: 24, paddingInline: 8 },
  planSteps: {
    listStyle: "none",
    margin: 0,
    maxHeight: 260,
    overflow: "auto",
    padding: "4px 20px",
  },
  planStep: {
    borderBottomColor: tokens.subtleBorder,
    borderBottomStyle: "solid",
    borderBottomWidth: { default: 1, ":last-child": 0 },
    display: "flex",
    flexDirection: "column",
    gap: 2,
    paddingBlock: 6,
  },
  planStepTop: { alignItems: "baseline", display: "flex", fontSize: 13, gap: 8 },
  planStepState: { color: tokens.muted, fontSize: 11, marginLeft: "auto", whiteSpace: "nowrap" },
  planDescription: { color: tokens.muted, fontSize: 12, margin: 0, padding: "12px 20px 0" },
  planDialog: { width: "min(480px, 92%)" },

  // Plugins
  pluginGroup: { display: "flex", flexDirection: "column", gap: 6 },
  pluginHeader: {
    alignItems: "center",
    display: "flex",
    fontSize: 11,
    gap: 8,
    paddingInline: 12,
  },
  pluginName: { fontSize: 13, fontWeight: 600 },
  pluginCount: { color: tokens.faint, marginLeft: "auto" },
  pluginCard: {
    backgroundColor: tokens.elevated,
    borderColor: tokens.subtleBorder,
    borderRadius: 6,
    borderStyle: "solid",
    borderWidth: 1,
    overflow: "hidden",
  },
  pluginRow: {
    alignItems: "center",
    backgroundColor: { default: "transparent", ":hover": tokens.hover },
    borderBottomColor: tokens.subtleBorder,
    borderBottomStyle: "solid",
    borderBottomWidth: { default: 1, ":last-child": 0 },
    borderWidth: 0,
    color: tokens.text,
    columnGap: 16,
    cursor: "pointer",
    display: "grid",
    gridTemplateColumns: {
      default: "minmax(0,0.9fr) minmax(0,1.6fr) 48px",
      [PANEL_BELOW_NARROW]: "minmax(0,1fr) 48px",
    },
    height: 42,
    paddingInline: 12,
    textAlign: "left",
    width: "100%",
  },
  pluginSkill: { fontSize: 13, fontWeight: 600 },
  pluginDescription: {
    color: tokens.muted,
    fontSize: 12,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },

  // Add skill sheet
  sheetBackdrop: {
    display: "flex",
    inset: 0,
    justifyContent: "flex-end",
    position: "absolute",
    zIndex: 8,
  },
  sheetScrim: {
    backgroundColor: tokens.scrim,
    borderWidth: 0,
    cursor: "default",
    inset: 0,
    padding: 0,
    position: "absolute",
  },
  sheet: {
    backgroundColor: tokens.background,
    borderLeftColor: tokens.border,
    borderLeftStyle: "solid",
    borderLeftWidth: 1,
    boxShadow: "-16px 0 48px oklch(0 0 0 / .3)",
    display: "flex",
    flexDirection: "column",
    maxWidth: "100%",
    position: "relative",
    width: 400,
  },
  sheetHeader: {
    alignItems: "center",
    display: "flex",
    justifyContent: "space-between",
    padding: "14px 12px 10px 20px",
  },
  sheetTitle: { fontSize: 14, fontWeight: 600, margin: 0 },
  sheetTabs: {
    borderBottomColor: tokens.border,
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
    display: "flex",
    paddingInline: 16,
  },
  sheetTab: {
    backgroundColor: "transparent",
    borderBottomColor: "transparent",
    borderBottomStyle: "solid",
    borderBottomWidth: 2,
    borderWidth: 0,
    color: { default: tokens.muted, ":hover": tokens.text },
    cursor: "pointer",
    fontSize: 13,
    height: 36,
    paddingInline: 12,
  },
  sheetTabOn: { borderBottomColor: tokens.accent, color: tokens.text },
  sheetBody: {
    display: "flex",
    flex: 1,
    flexDirection: "column",
    gap: 18,
    minHeight: 0,
    overflow: "auto",
    padding: "16px 20px",
    scrollbarWidth: "none",
  },
  field: { display: "flex", flexDirection: "column", gap: 8 },
  textInput: {
    backgroundColor: "transparent",
    borderColor: { default: tokens.border, ":focus": tokens.accent },
    borderRadius: 4,
    borderStyle: "solid",
    borderWidth: 1,
    color: tokens.text,
    fontSize: 13,
    height: 32,
    outline: "none",
    paddingInline: 10,
    "::placeholder": { color: tokens.faint },
    [MOBILE]: { fontSize: 16 },
  },
  fieldHelp: { color: tokens.faint, fontSize: 11 },
  foundSkill: { alignItems: "center", display: "flex", fontSize: 13, gap: 8 },
  destination: {
    alignItems: "center",
    cursor: "pointer",
    display: "grid",
    gap: 10,
    gridTemplateColumns: "16px minmax(0,1fr) 16px",
    position: "relative",
  },
  destinationCopy: { display: "flex", flexDirection: "column", fontSize: 13, minWidth: 0 },
  destinationPath: { color: tokens.faint, fontFamily: monoStack, fontSize: 10 },
  checkboxInput: { gridColumn: 3, gridRow: 1, height: 16, margin: 0, opacity: 0, width: 16 },
  checkbox: {
    alignItems: "center",
    borderColor: tokens.strongBorder,
    borderRadius: 4,
    borderStyle: "solid",
    borderWidth: 1,
    color: "oklch(1 0 0)",
    display: "inline-flex",
    gridColumn: 3,
    gridRow: 1,
    height: 16,
    justifyContent: "center",
    outline: {
      default: "none",
      [stylex.when.siblingBefore(":focus-visible")]: `2px solid ${tokens.accent}`,
    },
    outlineOffset: 2,
    pointerEvents: "none",
    width: 16,
  },
  checkboxOn: { backgroundColor: tokens.accentSolid, borderColor: tokens.accentSolid },
  checkboxCovered: { opacity: 0.5 },
  sheetFooter: {
    borderTopColor: tokens.border,
    borderTopStyle: "solid",
    borderTopWidth: 1,
    display: "flex",
    gap: 8,
    justifyContent: "flex-end",
    padding: "14px 20px",
  },

  // Compare dialog
  compareBackdrop: {
    alignItems: "center",
    backgroundColor: tokens.scrim,
    display: "flex",
    inset: 0,
    justifyContent: "center",
    position: "absolute",
    zIndex: 8,
  },
  compareDialog: {
    backgroundColor: tokens.background,
    borderColor: tokens.border,
    borderRadius: 10,
    borderStyle: "solid",
    borderWidth: 1,
    boxShadow: "0 24px 80px oklch(0 0 0 / .45)",
    display: "flex",
    flexDirection: "column",
    maxHeight: "85%",
    overflow: "hidden",
    width: "min(720px, 92%)",
  },
  compareHeader: {
    alignItems: "center",
    borderBottomColor: tokens.border,
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
    display: "flex",
    justifyContent: "space-between",
    padding: "12px 12px 12px 20px",
  },
  comparePickers: {
    display: "grid",
    gap: 12,
    gridTemplateColumns: "1fr 1fr",
    padding: "12px 20px 0",
  },
  comparePicker: { justifyContent: "space-between", minWidth: 0, overflow: "hidden" },
  diff: {
    borderColor: tokens.border,
    borderRadius: 6,
    borderStyle: "solid",
    borderWidth: 1,
    fontFamily: monoStack,
    fontSize: 12,
    margin: 20,
    overflow: "hidden",
  },
  diffHeader: {
    backgroundColor: tokens.surface,
    borderBottomColor: tokens.border,
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
    display: "grid",
    gap: 10,
    gridTemplateColumns: "1fr auto auto",
    padding: "8px 12px",
  },
  diffRow: {
    alignItems: "center",
    color: tokens.muted,
    display: "grid",
    gridTemplateColumns: "34px 34px minmax(0, 1fr)",
    minHeight: 24,
    paddingInline: 4,
  },
  diffRemoved: { backgroundColor: "oklch(0.645 0.208 25.331 / .14)", color: tokens.text },
  diffAdded: { backgroundColor: "oklch(0.696 0.149 162.48 / .14)", color: tokens.text },

  fixed: { flexShrink: 0 },
  rowUses: {
    color: tokens.faint,
    flexShrink: 0,
    fontSize: 12,
    fontVariantNumeric: "tabular-nums",
  },

  // Detail
  detailLayout: {
    alignItems: "start",
    display: "grid",
    gap: 32,
    gridTemplateColumns: { default: "minmax(0,1fr) 250px", [PANEL_BELOW_WIDE]: "minmax(0,1fr)" },
  },
  detailMain: { display: "flex", flexDirection: "column", gap: 20, minWidth: 0 },
  detailIntro: { alignItems: "flex-start", display: "flex", flexDirection: "column", gap: 6 },
  detailTitle: { fontSize: 18, fontWeight: 600, margin: 0 },
  detailSource: { color: tokens.faint, fontSize: 12 },
  detailDescription: { color: tokens.muted, fontSize: 13, lineHeight: 1.5, margin: "4px 0 0" },
  pill: {
    backgroundColor: tokens.accentSoft,
    borderRadius: 999,
    color: tokens.accent,
    fontSize: 11,
    marginTop: 4,
    maxWidth: "100%",
    overflow: "hidden",
    paddingBlock: 3,
    paddingInline: 8,
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  pillDanger: { backgroundColor: "oklch(0.645 0.208 25.331 / .12)", color: tokens.danger },
  pillWarning: { backgroundColor: "oklch(0.769 0.165 70.08 / .12)", color: tokens.warning },
  locationGroup: { marginTop: { default: 10, ":nth-child(2)": 0 } },
  locationRow: {
    alignItems: "center",
    display: "grid",
    gap: 10,
    gridTemplateColumns: "minmax(0,1fr) auto auto",
    height: 32,
  },
  locationMain: {
    alignItems: "center",
    color: tokens.text,
    display: "flex",
    fontSize: 13,
    gap: 8,
    minWidth: 0,
    whiteSpace: "nowrap",
  },
  locationPath: {
    color: tokens.faint,
    display: { default: "block", [PANEL_BELOW_MEDIUM]: "none" },
    fontFamily: monoStack,
    fontSize: 11,
    marginLeft: 4,
    overflow: "hidden",
    textOverflow: "ellipsis",
    whiteSpace: "nowrap",
  },
  switchTrack: {
    backgroundColor: tokens.strongBorder,
    borderRadius: 999,
    borderWidth: 0,
    cursor: "pointer",
    display: "inline-flex",
    height: 16,
    padding: 2,
    transition: "background-color 150ms ease-out",
    width: 26,
  },
  switchTrackOn: { backgroundColor: tokens.accentSolid },
  switchKnob: {
    backgroundColor: "oklch(1 0 0)",
    borderRadius: "50%",
    display: "block",
    height: 12,
    transition: "transform 150ms ease-out",
    width: 12,
  },
  switchKnobOn: { transform: "translateX(10px)" },
  invocation: {
    borderTopColor: tokens.subtleBorder,
    borderTopStyle: "solid",
    borderTopWidth: 1,
    display: "flex",
    flexDirection: "column",
    gap: 8,
    marginTop: 8,
    paddingTop: 14,
  },
  invocationRow: {
    alignItems: "center",
    display: "flex",
    flexWrap: "wrap",
    gap: 10,
    justifyContent: "space-between",
  },
  invocationName: { alignItems: "center", display: "flex", fontSize: 13, gap: 8 },
  invocationNote: { color: tokens.faint, fontSize: 12, margin: 0 },
  rail: {
    columnGap: 16,
    display: { default: "grid", [PANEL_BELOW_WIDE]: "none" },
    fontSize: 12,
    gridTemplateColumns: "64px minmax(0,1fr)",
    margin: 0,
    rowGap: 14,
  },
});
