import type { ReactNode } from "react";
import * as stylex from "@stylexjs/stylex";
import { ChevronDown } from "lucide-react";

import { siteTokens, siteType } from "../SiteTheme.stylex";
import { DOCS_URL } from "../site-links";
import { closeDisclosureWithMotion } from "./disclosure-close";
import { homeSectionStyles as section, homeSpacing } from "./HomeSection.stylex";

function Code({ children }: { children: ReactNode }) {
  return <code {...stylex.props(section.code)}>{children}</code>;
}

const questions: ReadonlyArray<{ question: string; answer: ReactNode }> = [
  {
    question: "Which agents does it work with?",
    answer: (
      <>
        Claude Code, Codex, OpenCode, pi, Cursor and Grok Build, plus the shared{" "}
        <Code>.agents</Code> folder. It finds skills globally and in the projects you work in.
      </>
    ),
  },
  {
    question: "Which agents record the skill list?",
    answer:
      "Claude Code and Codex sessions can include a recorded list. Coverage depends on the agent and its log format. Open a session to see the evidence Skill Studio found.",
  },
  {
    question: "Does it change my agent settings?",
    answer:
      "A scan reads your settings. You can preview a different listing budget and choose to save a supported Claude Code or Codex setting. Turning a skill off for one agent can also change that agent’s settings, and turning it on again takes the change out.",
  },
  {
    question: "How accurate is the listing?",
    answer:
      "The listing predicts which descriptions fit using the skills and settings on your Mac. Compare that prediction with the recorded list when a session includes one. The app labels possible misses as guesses.",
  },
  {
    question: "Does parking delete a skill?",
    answer: "No. The skill moves to a parked folder, and you can unpark it at any time.",
  },
  {
    question: "Can I undo a change?",
    answer: "Yes. Activity shows which changes you can restore. To undo a park, unpark the skill.",
  },
  {
    question: "Why not just use npx skills?",
    answer: (
      <>
        Skill Studio uses <Code>npx skills</Code> and dotagents to install, update and remove
        skills. It adds what they do not do: what each model sees of your skills, one view of every
        agent's folders, the copies that differ, broken skills, which skills ran, and park with
        undo.
      </>
    ),
  },
  {
    question: "Can I turn a skill off for one agent only?",
    answer:
      "Yes. For Claude Code, Codex and OpenCode, Skill Studio writes that agent’s own setting and moves no files. For Cursor, pi and Grok Build, it gives each agent its own copy and parks that one. You see the change first, and you can undo it.",
  },
  {
    question: "Does it send my data anywhere?",
    answer:
      "The app runs on your Mac without an account. A scan reads agent settings, session files and skill folders, and does not search the rest of your disk. Browsing, installing and checking for updates use the network. You can turn off crash reports and performance telemetry in Settings. If you connect an MCP client, its model provider can receive the tool results.",
  },
  {
    question: "Is it free?",
    answer: "Yes. It is open source under the MIT license.",
  },
];

export function FaqSection() {
  return (
    <div {...stylex.props(section.columns)}>
      <div>
        <h2 {...stylex.props(section.title, styles.title)}>Questions.</h2>
        <div {...stylex.props(styles.links)}>
          <a href={DOCS_URL} {...stylex.props(section.textLink)}>
            Read the docs <span aria-hidden="true">→</span>
          </a>
        </div>
      </div>
      <div {...stylex.props(styles.list)}>
        {questions.map(({ question, answer }) => (
          <details
            key={question}
            {...stylex.props(stylex.defaultMarker(), section.disclosure, styles.item)}
          >
            <summary onClick={closeDisclosureWithMotion} {...stylex.props(styles.summary)}>
              {question}
              <ChevronDown
                aria-hidden="true"
                size={14}
                {...stylex.props(section.disclosureChevron, styles.chevron)}
              />
            </summary>
            <div {...stylex.props(section.disclosureClip)}>
              <p {...stylex.props(styles.answer)}>{answer}</p>
            </div>
          </details>
        ))}
      </div>
    </div>
  );
}

const HOVER = "@media (hover: hover) and (pointer: fine)";

const styles = stylex.create({
  // The link under the title is a 44px target with its text in the middle, so
  // 8px here puts that text as far from the title as an intro line elsewhere.
  title: { marginBottom: 8 },
  links: {
    alignItems: "flex-start",
    display: "flex",
    flexDirection: "column",
    "@media (max-width: 760px)": { flexDirection: "row", flexWrap: "wrap", gap: "0 20px" },
  },
  list: {
    borderTopColor: siteTokens.border,
    borderTopStyle: "solid",
    borderTopWidth: 1,
    "@media (max-width: 760px)": { marginTop: homeSpacing.contentGap },
  },
  item: {
    borderBottomColor: siteTokens.border,
    borderBottomStyle: "solid",
    borderBottomWidth: 1,
  },
  summary: {
    alignItems: "center",
    color: siteTokens.text,
    cursor: "pointer",
    display: "flex",
    fontSize: siteType.body,
    fontWeight: 550,
    gap: 12,
    justifyContent: "space-between",
    letterSpacing: "-.02em",
    listStyle: "none",
    minHeight: 58,
    padding: "14px 0",
    ":focus-visible": {
      outlineColor: siteTokens.muted,
      outlineOffset: 4,
      outlineStyle: "solid",
      outlineWidth: 2,
    },
  },
  chevron: {
    color: {
      default: siteTokens.muted,
      [HOVER]: { [stylex.when.ancestor(":hover")]: siteTokens.text },
    },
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
