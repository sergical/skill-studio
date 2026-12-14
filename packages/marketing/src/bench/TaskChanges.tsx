import * as stylex from "@stylexjs/stylex";
import { siteTokens, siteType } from "../SiteTheme.stylex";
import { change, comparisons, SUMMARIES, updates } from "../home/benchmark-data";
import { homeSectionStyles } from "../home/HomeSection.stylex";
import { difference } from "./bench-model";

export function TaskChanges({ includeCache }: { includeCache: boolean }) {
  return (
    <table {...stylex.props(styles.breakdown)}>
      <caption {...stylex.props(homeSectionStyles.visuallyHidden)}>
        Change with Skill Studio compared with file search, by task
      </caption>
      <thead>
        <tr>
          <th scope="col" {...stylex.props(styles.column, styles.taskColumn)}>
            All tasks
          </th>
          {comparisons.map(({ key, label }) => (
            <th key={key} scope="col" {...stylex.props(styles.column)}>
              {key === "cost" ? "Cost" : label}
            </th>
          ))}
        </tr>
      </thead>
      <tbody>
        {SUMMARIES.map(({ id, label, byHand, studio }) => (
          <tr key={id}>
            <th scope="row" {...stylex.props(styles.question)}>
              {label}
            </th>
            {comparisons.map(({ key }) => {
              const value = (totals: typeof byHand) =>
                totals[key] - (key === "tokens" && !includeCache ? totals.cache_reads : 0);
              const delta = difference(key, value(byHand), value(studio));
              return (
                <td key={key} {...stylex.props(styles.delta)} data-trend={delta.tone}>
                  {delta.text}
                </td>
              );
            })}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

export function UpdateNote() {
  const before = updates.byHand;
  const after = updates.studio;
  const delta = change(before.tokens, after.tokens);
  if (delta <= 0 || after.tokens - after.cache_reads > before.tokens - before.cache_reads)
    return null;
  return (
    <p {...stylex.props(homeSectionStyles.note, styles.updateNote)}>
      <strong {...stylex.props(styles.emphasis)}>Why +{delta}%?</strong> Agents read more from
      cache, where tokens cost less.
    </p>
  );
}

const styles = stylex.create({
  emphasis: { color: siteTokens.text, fontWeight: 650 },
  breakdown: {
    width: "100%",
    marginTop: 28,
    fontSize: siteType.label,
    fontVariantNumeric: "tabular-nums",
    lineHeight: 1.45,
    borderCollapse: "collapse",
    color: siteTokens.muted,
    textAlign: "end",
  },
  taskColumn: { textAlign: "start" },
  column: { paddingBottom: 8, fontWeight: 560 },
  question: {
    color: siteTokens.text,
    fontWeight: 550,
    textAlign: "start",
    paddingBlock: 12,
    paddingInlineEnd: 8,
    borderTopStyle: "solid",
    borderTopWidth: 1,
    borderTopColor: siteTokens.border,
    textWrap: "pretty",
  },
  delta: {
    paddingBlock: 12,
    fontWeight: 600,
    width: "16%",
    minWidth: "3.25rem",
    borderTopStyle: "solid",
    borderTopWidth: 1,
    borderTopColor: siteTokens.border,
  },

  updateNote: {
    marginTop: 6,
  },
});
