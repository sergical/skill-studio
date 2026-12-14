import { useState } from "react";
import * as stylex from "@stylexjs/stylex";
import { Download } from "lucide-react";

import { Button } from "@skill-studio/ui";
import { AgentIcon, agentLabels } from "../AgentIcon";
import { SiteHeader, SiteFooter, siteLayout } from "../SiteChrome";
import { siteTokens, siteType } from "../SiteTheme.stylex";
import { BENCH_TITLE, data } from "../home/benchmark-data";
import { chartBars, chartTokens } from "../home/BenchmarkChart.stylex";
import { Disclosure } from "../home/Disclosure";
import { homeSectionStyles } from "../home/HomeSection.stylex";
import { Segmented, Switch } from "../home/listing-calc/controls";
import { TaskChanges, UpdateNote } from "./TaskChanges";
import {
  difference,
  downloadRuns,
  formatted,
  methods,
  methodLabel,
  metrics,
  reading,
  results,
  tasks,
  type AgentResult,
  type Metric,
  type Task,
} from "./bench-model";

const shortLabels = {
  tokens: "Tokens",
  cost: "Cost",
  seconds: "Time",
  calls: "Calls",
  correct: "Score",
};
const date = new Date(data.generated).toLocaleDateString("en-US", {
  timeZone: "UTC",
  month: "short",
  day: "numeric",
  year: "numeric",
});

interface RowProps {
  row: AgentResult;
  metric: Metric;
  includeCache: boolean;
  scale: number;
}

function AgentRow({ row, metric, includeCache, scale }: RowProps) {
  const name = agentLabels[row.agent];
  const delta = difference(metric, row.raw[metric], row.mcp[metric]);
  const label = (
    <span className="bench-agent">
      <span className="bench-name">
        <span aria-hidden="true">
          <AgentIcon agent={row.agent} color size={28} />
        </span>
        <span>
          {name}
          <small>{row.label}</small>
        </span>
      </span>
      <span className="bench-bars">
        {methods.map((method) => (
          <span key={method} className="bench-bar">
            <span {...stylex.props(homeSectionStyles.visuallyHidden)}>{methodLabel[method]}</span>
            <span className="bench-track" aria-hidden="true">
              <span
                data-method={method}
                {...stylex.props(chartBars[method])}
                style={{
                  clipPath: `inset(0 ${100 - (100 * row[method][metric]) / scale}% 0 0 round 4px)`,
                }}
              >
                {row.pairs.map((pair) => (
                  <span
                    key={`${pair.task}-${pair.rep}`}
                    title={`${tasks.find((t) => t.value === pair.task)?.label} ${pair.rep} · ${methodLabel[method]} · ${formatted(metric, reading(pair[method], metric, includeCache), pair.questions, true)}`}
                    style={{
                      width: `${(100 * reading(pair[method], metric, includeCache)) / scale}%`,
                    }}
                  />
                ))}
              </span>
            </span>
            {formatted(metric, row[method][metric], row.questions)}
          </span>
        ))}
      </span>
      <span data-trend={delta.tone}>{delta.text}</span>
    </span>
  );
  return (
    <Disclosure label={label}>
      <table className="bench-trials">
        <caption {...stylex.props(homeSectionStyles.visuallyHidden)}>
          {name} · {metrics.find((m) => m.key === metric)?.label} per run
        </caption>
        <thead>
          <tr>
            <th scope="col">Run</th>
            {methods.map((method) => (
              <th key={method} scope="col">
                {methodLabel[method]}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {row.pairs.map((pair) => (
            <tr key={`${pair.task}-${pair.rep}`}>
              <th scope="row">
                {tasks.find((t) => t.value === pair.task)?.label} {pair.rep}
              </th>
              {methods.map((method) => (
                <td key={method}>
                  {formatted(
                    metric,
                    reading(pair[method], metric, includeCache),
                    pair.questions,
                    true,
                  )}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </Disclosure>
  );
}

interface Filters {
  metric: Metric;
  task: Task;
  includeCache: boolean;
}

function readFilters(): Filters {
  const query = new URLSearchParams(globalThis.location?.search);
  return {
    task: tasks.find(({ value }) => value === query.get("task"))?.value ?? "all",
    metric: metrics.find(({ key }) => key === query.get("metric"))?.key ?? "tokens",
    includeCache: query.get("cache") !== "off",
  };
}

export function BenchPage() {
  const [filters, setFilters] = useState(readFilters);
  const { task, metric, includeCache } = filters;

  function select(change: Partial<Filters>) {
    const next = { ...filters, ...change };
    setFilters(next);
    // Copying the URL shares the comparison. Back still returns to the homepage.
    const url = new URL(window.location.href);
    const query = url.searchParams;
    if (next.task === "all") query.delete("task");
    else query.set("task", next.task);
    if (next.metric === "tokens") query.delete("metric");
    else query.set("metric", next.metric);
    if (next.includeCache) query.delete("cache");
    else query.set("cache", "off");
    history.replaceState(history.state, "", url);
  }

  const selection = results(task, includeCache);
  const scale = Math.max(...selection.agents.flatMap((row) => [row.raw[metric], row.mcp[metric]]));
  const pairLabel = (key: Metric) =>
    `${formatted(key, selection.raw[key], selection.questions)} → ${formatted(key, selection.mcp[key], selection.questions)}`;
  return (
    <div id="top" {...stylex.props(siteLayout.page)}>
      <SiteHeader page="other" showThemeToggle />
      <main id="main" {...stylex.props(siteLayout.container, styles.report)}>
        <div className="bench-report">
          <header className="bench-top">
            <div>
              <h1>{BENCH_TITLE}</h1>
              <p>File search vs. Skill Studio’s MCP server on the same {data.size} skills.</p>
            </div>
            <Segmented
              label="Task"
              options={tasks}
              value={task}
              onChange={(task) => select({ task })}
              sliding
            />
          </header>
          <div className="bench-metrics" role="group" aria-label="Compare by">
            {metrics.map(({ key, label }) => {
              const delta = difference(key, selection.raw[key], selection.mcp[key]);
              return (
                <Button
                  key={key}
                  type="button"
                  aria-pressed={key === metric}
                  onClick={() => select({ metric: key })}
                  aria-label={`${label}${key === "correct" ? " score" : ""} ${delta.text}, ${pairLabel(key)}`}
                >
                  <span className="bench-wide">{label}</span>
                  <span className="bench-small">{shortLabels[key]}</span>
                  <strong data-trend={delta.tone}>{delta.text}</strong>
                  <span className="bench-wide">{pairLabel(key)}</span>
                </Button>
              );
            })}
          </div>
          <section aria-labelledby="bench-agent-title">
            <div className="bench-key">
              <h2 id="bench-agent-title">
                <span className="bench-wide">{metrics.find((m) => m.key === metric)?.label}</span>
                <span className="bench-small">{shortLabels[metric]}</span> by agent
              </h2>
              <div className="bench-legend">
                {methods.map((method) => (
                  <span key={method}>
                    <i {...stylex.props(chartBars[method])} />
                    {methodLabel[method]}
                    <b className="bench-small">
                      {formatted(metric, selection[method][metric], selection.questions)}
                    </b>
                  </span>
                ))}
              </div>
              <div>
                <Switch
                  label={
                    <>
                      <span className="bench-wide">Include cache reads</span>
                      <span className="bench-small">Cache reads</span>
                    </>
                  }
                  checked={includeCache}
                  onChange={(includeCache) => select({ includeCache, metric: "tokens" })}
                />
              </div>
            </div>
            {selection.agents.map((row) => (
              <AgentRow
                key={row.key}
                row={row}
                metric={metric}
                scale={scale}
                includeCache={includeCache}
              />
            ))}
            <p className="bench-hint">
              {metric === "correct"
                ? "We scored each question separately. Open an agent for scores by run."
                : "Each segment is one run. Open an agent for details."}
            </p>
          </section>
          <section className="bench-tasks" aria-label="All tasks">
            <TaskChanges includeCache={includeCache} />
            {includeCache ? (
              <UpdateNote />
            ) : (
              <p {...stylex.props(homeSectionStyles.note)}>
                Token totals exclude cache reads. Costs still include them.
              </p>
            )}
          </section>
          <Disclosure label="How we tested">
            <div className="bench-method">
              <p>
                Each agent got one prompt per task and three runs per method. We reset the same{" "}
                {data.size}-skill test library between runs, checked each answer and retried one
                failed run.
              </p>
              <p>
                Totals cover {data.total_runs} scored runs. Time is cumulative on a shared Mac.
                Claude Code and pi reported costs. We estimated Codex and OpenCode costs at API
                rates.
              </p>
            </div>
          </Disclosure>
          <div className="bench-export">
            <time dateTime={data.generated}>{date}</time>
            <Button
              type="button"
              {...stylex.props(homeSectionStyles.textLink, styles.download)}
              onClick={downloadRuns}
            >
              <Download size={16} aria-hidden="true" /> Download all {data.total_runs} runs (CSV)
            </Button>
          </div>
        </div>
      </main>
      <SiteFooter page="other" />
    </div>
  );
}

const styles = stylex.create({
  report: {
    "--bench-text": siteTokens.text,
    "--bench-muted": siteTokens.muted,
    "--bench-line": siteTokens.border,
    "--bench-bg": siteTokens.background,
    "--bench-good": chartTokens.saving,
    "--bench-warn": siteTokens.warning,
    "--bench-track": chartTokens.grid,
    "--bench-label": siteType.label,
    "--bench-body": siteType.body,
  },
  download: {
    borderWidth: 0,
    backgroundColor: "transparent",
    cursor: "pointer",
    fontFamily: "inherit",
    padding: 0,
  },
});
