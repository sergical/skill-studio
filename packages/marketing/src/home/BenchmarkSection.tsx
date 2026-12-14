import * as stylex from "@stylexjs/stylex";
import { ArrowRight } from "lucide-react";

import { BENCH_URL } from "../site-links";
import { siteTokens, siteType } from "../SiteTheme.stylex";
import {
  agentCount,
  BENCH_TITLE,
  change,
  comparisons,
  data,
  fileSearch,
  formatTotal,
  skillStudio,
} from "./benchmark-data";
import { chartBars, chartTokens } from "./BenchmarkChart.stylex";
import { homeSectionStyles } from "./HomeSection.stylex";
import { MetaLink } from "./MetaLink";

function Comparison({ metric }: { metric: (typeof comparisons)[number] }) {
  const { key, label, less, more } = metric;
  const before = fileSearch[key];
  const after = skillStudio[key];
  const delta = change(before, after);
  return (
    <li aria-labelledby={`total-${key}`} {...stylex.props(styles.task)}>
      <div {...stylex.props(styles.taskHeading)}>
        <h3 id={`total-${key}`} {...stylex.props(homeSectionStyles.label)}>
          {label}
        </h3>
        <span {...stylex.props(styles.saving, delta < 0 && styles.faster)}>
          {delta === 0 ? "No change" : `${Math.abs(delta)}% ${delta < 0 ? less : more}`}
        </span>
      </div>
      {[before, after].map((value, i) => (
        <div key={i} {...stylex.props(styles.timeRow)}>
          <span>{i ? "Skill Studio" : "File search"}</span>
          <span aria-hidden="true" {...stylex.props(styles.track)}>
            <span
              {...stylex.props(
                styles.bar,
                styles.width((100 * value) / Math.max(before, after)),
                i === 1 ? chartBars.mcp : chartBars.raw,
              )}
            />
          </span>
          <span {...stylex.props(styles.time)}>{formatTotal(key, value)}</span>
        </div>
      ))}
    </li>
  );
}

export function BenchmarkSection() {
  return (
    <div {...stylex.props(homeSectionStyles.columns)}>
      <div>
        <h2 {...stylex.props(homeSectionStyles.title)}>{BENCH_TITLE}</h2>
        <p {...stylex.props(homeSectionStyles.intro)}>
          We gave {agentCount} agents the same {data.size} skills and three tasks.
        </p>
      </div>
      <div>
        <ul {...stylex.props(styles.tasks)}>
          {comparisons.map((metric) => (
            <Comparison key={metric.key} metric={metric} />
          ))}
        </ul>
        <p {...stylex.props(homeSectionStyles.note)}>
          Tokens include cache reads. Some costs are estimates.
        </p>
        <div {...stylex.props(styles.link)}>
          <MetaLink href={BENCH_URL}>
            Explore all {data.total_runs} runs <ArrowRight size={16} aria-hidden="true" />
          </MetaLink>
        </div>
      </div>
    </div>
  );
}

const styles = stylex.create({
  link: { marginTop: 4 },
  tasks: { display: "grid", gap: 28, listStyle: "none", margin: 0, padding: 0 },
  task: { display: "grid", gap: 10 },
  taskHeading: {
    alignItems: "baseline",
    display: "flex",
    gap: "4px 16px",
    justifyContent: "space-between",
    marginBottom: 2,
  },
  saving: {
    fontSize: siteType.body,
    fontWeight: 680,
    lineHeight: 1.5,
    fontVariantNumeric: "tabular-nums",
    whiteSpace: "nowrap",
  },
  faster: { color: chartTokens.saving },
  timeRow: {
    alignItems: "center",
    color: siteTokens.muted,
    display: "grid",
    fontSize: siteType.label,
    lineHeight: 1.5,
    gridTemplateColumns: "5rem minmax(0,1fr) 4.75rem",
    gap: { default: 16, "@media (max-width: 500px)": 8 },
  },
  time: {
    color: siteTokens.text,
    textAlign: "end",
    fontWeight: 600,
    fontVariantNumeric: "tabular-nums",
    whiteSpace: "nowrap",
  },
  track: { backgroundColor: chartTokens.grid, height: 16, borderRadius: 4 },
  bar: {
    display: "block",
    height: "100%",
    borderRadius: "inherit",
  },
  width: (percent: number) => ({ width: `${percent}%` }),
});
