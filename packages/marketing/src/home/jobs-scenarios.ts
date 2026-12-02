// ============================================================================
// Skill Studio - Interactive Fixer scenarios
// Five everyday multi-agent skill problems paired with the real manual checks
// they replace and the available Skill Studio operation.
// ============================================================================

export interface Scenario {
  id: "ignored" | "unused" | "budget" | "update" | "share";
  question: string;
  painSummary: string;
  painCost: string;
  painSteps: ReadonlyArray<string>;
  painTerminal: ReadonlyArray<{ text: string; tone?: "cmd" | "err" | "warn" | "dim" }>;
  fixVerb: string;
  solutionHeadline: string;
  solutionSummary: string;
  solutionOutcome: string;
  command: string;
}

export const SCENARIOS: ReadonlyArray<Scenario> = [
  {
    id: "ignored",
    question: "“Why did Claude ignore my skill?”",
    painSummary:
      "You installed a skill, asked for it, and the agent ignored it. No error, just silence.",
    painCost: "Inspect files and logs",
    painSteps: [
      "Check ~/.claude/skills, ~/.codex/skills, ~/.agents/skills",
      "Inspect symlinks to see if the target repo moved",
      "Open SKILL.md to check broken YAML frontmatter",
      "Grep raw .jsonl session logs to see if it even loaded",
    ],
    painTerminal: [
      { text: "$ ls -la ~/.claude/skills/pdf-tools", tone: "cmd" },
      { text: "pdf-tools -> /Users/you/old-repo/pdf-tools  (broken)", tone: "err" },
      { text: "$ grep -rn 'writing-skills' ~/.claude/projects/", tone: "cmd" },
      { text: "(no description in prompt; cut by 1% budget?)", tone: "warn" },
      { text: "$ head -n 12 ~/.claude/skills/motion/SKILL.md", tone: "cmd" },
      { text: "# still guessing which session saw what…", tone: "dim" },
    ],
    fixVerb: "Inspect the example",
    solutionHeadline: "Inspect recorded use and repair a malformed description.",
    solutionSummary:
      "Sessions shows evidence of a load. Diagnose identifies a malformed skill, and Fix can repair an unquoted colon in its description.",
    solutionOutcome: "Frontmatter repaired",
    command: "npx skill-studio@latest sessions",
  },
  {
    id: "unused",
    question: "“Which skills are wasting my budget?”",
    painSummary:
      "Dozens of skills you tried once still eat listing budget every session, pushing the skills you actually need down to name-only.",
    painCost: "Compare usage across agents",
    painSteps: [
      "Parse session logs across Claude Code, Codex and Cursor",
      "Count skill loads in the available sessions",
      "Manually move folders out of every agent directory",
      "Remember where you stashed them if you need one back",
    ],
    painTerminal: [
      { text: "$ find ~/.claude/projects -name '*.jsonl' -mtime -30", tone: "cmd" },
      { text: "Each matching file is a transcript to inspect.", tone: "dim" },
      { text: "$ mv ~/.claude/skills/release-notes ~/skills-bak/", tone: "cmd" },
      { text: "$ mv ~/.codex/skills/release-notes ~/skills-bak/", tone: "cmd" },
      { text: "# check whether links still reach the moved skill", tone: "err" },
    ],
    fixVerb: "Try parking idle skills",
    solutionHeadline: "Find skills with no recorded use in the selected window.",
    solutionSummary:
      "Usage counts loads found in local agent history. Park selected skills and unpark them when you need them.",
    solutionOutcome: "Park and unpark",
    command: "npx skill-studio@latest usage",
  },
  {
    id: "budget",
    question: "“Will raising my budget actually fix it?”",
    painSummary:
      "Changing Claude’s listing fraction or Codex’s token cap is blind guesswork until you restart and run a real session.",
    painCost: "Edit JSON · Restart · Guess",
    painSteps: [
      "Run wc -c across every installed SKILL.md description",
      "Hand-edit ~/.claude/settings.json or ~/.codex/config.toml",
      "Start a fresh session just to test if key skills fit",
      "Repeat until the skills you care about keep descriptions",
    ],
    painTerminal: [
      { text: "$ wc -c ~/.claude/skills/*/SKILL.md | tail -n 1", tone: "cmd" },
      { text: "  # full file sizes also include the skill bodies", tone: "warn" },
      { text: "$ vim ~/.claude/settings.json", tone: "cmd" },
      { text: '  "skillListingBudgetFraction": 0.02  // try 2%?', tone: "dim" },
      { text: "# restart Claude Code and hope writing-skills made the cut", tone: "dim" },
    ],
    fixVerb: "Preview 2% budget diff",
    solutionHeadline: "Preview which descriptions fit at a different budget.",
    solutionSummary:
      "Model listing predicts how a different Claude Code or Codex budget affects this library.",
    solutionOutcome: "Compare listing estimates",
    command: "npx skill-studio@latest listing",
  },
  {
    id: "update",
    question: "“Which agent has the stale copy?”",
    painSummary:
      "Claude Code has Tuesday’s skill, Codex has last month’s, and running a blind update risks clobbering the skill you tweaked locally.",
    painCost: "Compare copies and edits",
    painSteps: [
      "Diff ~/.claude/skills against ~/.codex/skills & ~/.cursor/skills",
      "Check which upstream repos pushed new versions",
      "Remember which SKILL.md files you edited by hand",
      "Update one by one so you don’t overwrite local tweaks",
    ],
    painTerminal: [
      { text: "$ diff -rq ~/.claude/skills ~/.codex/skills", tone: "cmd" },
      { text: "Files react-best-practices/SKILL.md differ", tone: "warn" },
      { text: "$ npx skills update", tone: "cmd" },
      { text: "WARNING: local changes in deploy-preview may be overwritten", tone: "err" },
    ],
    fixVerb: "Update safe copies now",
    solutionHeadline: "Update every agent together without touching your local edits.",
    solutionSummary:
      "Home flags outdated skills across every linked folder, can update clean copies, and pauses on anything you edited locally.",
    solutionOutcome: "Review the update plan",
    command: "npx skill-studio@latest outdated",
  },
  {
    id: "share",
    question: "“How do I share my skills with teammates?”",
    painSummary:
      "Onboarding a teammate means pasting repo links into Slack and hoping they put every folder in the right agent directory.",
    painCost: "Collect repository links",
    painSteps: [
      "Dump ~/.agents/.skill-lock.json and clean out personal skills",
      "Paste the git URLs and install commands into team docs",
      "Walk teammates through Claude, Codex and Cursor paths",
      "Ping the channel every time a skill updates upstream",
    ],
    painTerminal: [
      { text: "$ cat ~/.agents/.skill-lock.json | grep url", tone: "cmd" },
      { text: "# separate repository sources from local skills", tone: "dim" },
      { text: "# write the install instructions", tone: "warn" },
      { text: "# “hey, which folder does Codex read again?”", tone: "err" },
    ],
    fixVerb: "Preview the example pack",
    solutionHeadline: "Share a pack that teammates can preview before installing.",
    solutionSummary:
      "Teammates can inspect the skills in a pack, select what they need and check for updates later.",
    solutionOutcome: "One pack to share",
    command:
      "npx -y skill-studio@latest pack add sergical/skill-studio-fixtures --ref v1.0.0 --agent claude-code --dry-run",
  },
];
