import type { ReactNode } from "react";
import * as stylex from "@stylexjs/stylex";

import { siteTokens, siteType } from "../SiteTheme.stylex";
import { Disclosure } from "./Disclosure";
import { homeSectionStyles as section } from "./HomeSection.stylex";

function Code({ children }: { children: ReactNode }) {
  return <code {...stylex.props(section.code)}>{children}</code>;
}

const questions: ReadonlyArray<{ question: string; answer: ReactNode }> = [
  {
    question: "What does the agent prompt do?",
    answer: (
      <>
        Your agent suggests one change and waits for approval. If nothing needs fixing, it shows
        which skills fit or points you to the demo. On first use, <Code>npx</Code> downloads the CLI
        to your npm cache.
      </>
    ),
  },
  {
    question: "How reliable are usage and listing estimates?",
    answer:
      "Usage comes from local logs. Missing history means unknown usage. You can check listing estimates against saved Claude Code and Codex sessions when available.",
  },
  {
    question: "Does a scan change my settings?",
    answer: "No. You decide whether to save new listing limits in Claude Code or Codex.",
  },
  {
    question: "Does parking delete a skill?",
    answer: "No. You can restore parked skills anytime. Activity shows what else you can undo.",
  },
  {
    question: "Why not just use npx skills?",
    answer: (
      <>
        Skill Studio uses <Code>npx skills</Code> and dotagents for installs, updates and removals.
        It also tracks usage, compares copies and shows what each agent sees.
      </>
    ),
  },
  {
    question: "Can I disable a skill for just one agent?",
    answer:
      "Yes, for Claude Code, Codex, OpenCode, pi and Grok Build. For a shared skill, Skill Studio changes that agent's own settings and leaves the files in place. The Grok Build app has no such setting, so Skill Studio tells you when it still loads the skill, and parks a copy that only Grok Build has. You can preview and undo each change.",
  },
  {
    question: "What leaves my Mac?",
    answer:
      "Skill Studio scans agent settings, logs and skill folders locally. No account needed. Browsing, installs and update checks use the network. Crash reports, performance timings and anonymous usage counts can be turned off in Settings. Your MCP client may send tool results to its model provider.",
  },
  {
    question: "So it really was a skill issue?",
    answer: "Yes. For once, you can blame a broken symlink.",
  },
];

export function FaqSection() {
  return (
    <div {...stylex.props(section.columns)}>
      <h2 {...stylex.props(section.title)}>Still have questions?</h2>
      <div {...stylex.props(styles.list)}>
        {questions.map(({ question, answer }) => (
          <Disclosure key={question} label={question}>
            <p {...stylex.props(styles.answer)}>{answer}</p>
          </Disclosure>
        ))}
      </div>
    </div>
  );
}

const styles = stylex.create({
  list: {
    borderBottomColor: siteTokens.border,
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
  },
  answer: {
    color: siteTokens.muted,
    fontSize: siteType.body,
    lineHeight: 1.6,
    margin: 0,
    paddingBottom: 22,
    maxWidth: "62ch",
    textWrap: "pretty",
  },
});
