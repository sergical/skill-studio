import { useState } from "react";
import { agentDisplayName, agentIdFromDeploymentLabel } from "@skill-studio/lib";
import { Button } from "@skill-studio/ui";
import { useAppStore } from "../../store/appStore";
import { PageSection } from "../Shell/PageSection";
import { SelectControl } from "../ui/SelectControl";
import type { PluginInfo, SessionActionReport } from "@skill-studio/lib";

interface WeeklyActionsProps {
  harness: string;
  sessions: number;
  skill?: { name: string; project: string | null; agents: string[]; plugins: PluginInfo[] };
}

const OUTCOME = {
  confirmed: "Confirmed",
  unchanged: "Unchanged",
  failed: "Failed",
  unknown: "Uncertain",
};

function Attempts({ attempts }: Pick<SessionActionReport, "attempts">) {
  const [limit, setLimit] = useState(10);
  // Session numbers belong only to this read, never to the separate Recent sessions list.
  type Row = { sequence: number; attempt: (typeof attempts)[number] };
  const sessions = new Map<number, Row[]>();
  for (const attempt of attempts) {
    const group = sessions.get(attempt.session) ?? [];
    group.push({ sequence: group.length + 1, attempt });
    sessions.set(attempt.session, group);
  }
  return (
    <div>
      <p className="mt-2 text-text-secondary">
        Sessions are numbered for this check only, newest file first. Skills appear in order of
        first use before each attempt.
      </p>
      {[...sessions].slice(0, limit).map(([session, group]) => (
        <div key={session} className="mt-3">
          <p className="font-medium">Session {session}</p>
          <ol
            aria-label={`Session ${session}`}
            className="grid grid-cols-[4rem_6rem_minmax(0,1fr)] gap-x-3"
          >
            {group.map(({ sequence, attempt }) => (
              <li
                key={sequence}
                className="col-span-full grid min-h-8 grid-cols-subgrid items-baseline py-1"
              >
                <span>{attempt.action === "push" ? "Push" : "PR"}</span>
                <span>{OUTCOME[attempt.status]}</span>
                <span className="text-text-secondary wrap-anywhere">
                  {attempt.skills_before.join(" · ") || "No earlier skill recorded"}
                </span>
              </li>
            ))}
          </ol>
        </div>
      ))}
      {sessions.size > limit && (
        <Button variant="ghost" size="sm" onClick={() => setLimit(limit + 25)}>
          Show more sessions ({limit} of {sessions.size})
        </Button>
      )}
    </div>
  );
}

function countNote(report: SessionActionReport, hasRows: boolean, singleSkill: boolean) {
  if (!report.confirmed && !report.pushes.confirmed) return "No PRs or pushes were confirmed.";
  if (!hasRows) return "No skill use recorded before a confirmed action.";
  const basis = singleSkill
    ? "Counts match the recorded skill name across copies."
    : "Each skill counts once per confirmed action.";
  return `${basis} Earlier use doesn’t show whether the agent followed the skill.`;
}

interface ActionResultsProps {
  report: SessionActionReport;
  harness: string;
  skill?: WeeklyActionsProps["skill"];
}

function ActionResults({ report, harness, skill }: ActionResultsProps) {
  const [limit, setLimit] = useState(10);
  const [expanded, setExpanded] = useState(false);
  const { attempts, history_days, limit_per_agent, pushes } = report;
  const read = report.sessions_read[harness];
  const undated = report.window?.undated ?? 0;
  const prs = new Map(Object.entries(report.confirmed_by_skill));
  const updates = new Map(Object.entries(pushes.confirmed_by_skill));
  // One action can mention both names. Keep the reader’s rows separate to avoid counting it twice.
  const names = new Set<string>();
  if (skill) {
    for (const plugin of skill.plugins) {
      if (agentIdFromDeploymentLabel(plugin.harness) !== harness) continue;
      const qualified = `${plugin.name}:${skill.name}`;
      if (prs.has(qualified) || updates.has(qualified)) names.add(qualified);
    }
    if (!names.size || prs.has(skill.name) || updates.has(skill.name)) names.add(skill.name);
  } else {
    for (const name of prs.keys()) names.add(name);
    for (const name of updates.keys()) names.add(name);
  }
  const rows = [...names]
    .map((name) => ({ name, prs: prs.get(name) ?? 0, pushes: updates.get(name) ?? 0 }))
    .sort((a, b) => b.prs - a.prs || b.pushes - a.pushes);

  return (
    <div className="flex flex-col gap-3 text-small">
      <p className="text-text-secondary">
        Read {read} local {agentDisplayName(harness)} {read === 1 ? "session" : "sessions"}{" "}
        {skill && (skill.project ? "in this project " : "across all projects ")}from the newest{" "}
        {limit_per_agent} updated in {history_days} days. {report.coverage}
        {undated > 0 && ` Skipped ${undated} undated ${undated === 1 ? "attempt" : "attempts"}.`}
      </p>
      {read === 0 ? (
        <p>No readable local sessions in this period.</p>
      ) : attempts.length === 0 ? (
        <p>No PR or push attempts found in the last 7 days.</p>
      ) : (
        <>
          <table
            aria-label="Skills used before confirmed actions"
            className="w-full border-collapse text-right tabular-nums"
          >
            <thead>
              <tr className="h-8 border-b border-border-subtle">
                <th className="text-left font-medium">Skill used earlier</th>
                <th className="w-24 font-medium">PRs</th>
                <th className="w-24 font-medium">Pushes</th>
              </tr>
            </thead>
            <tbody>
              <tr className="h-8 font-medium">
                <th className="text-left font-medium">All confirmed</th>
                <td>{report.confirmed}</td>
                <td>{pushes.confirmed}</td>
              </tr>
              {rows.slice(0, limit).map(({ name, prs, pushes }) => (
                <tr key={name} className="h-8">
                  <th className="text-left font-normal wrap-anywhere">{name}</th>
                  <td>{prs}</td>
                  <td>{pushes}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {rows.length > limit && (
            <Button
              variant="ghost"
              size="sm"
              className="-ml-2.5 self-start"
              onClick={() => setLimit(limit + 25)}
            >
              Show more skills ({limit} of {rows.length})
            </Button>
          )}
          <p className="text-text-secondary">{countNote(report, rows.length > 0, !!skill)}</p>
          {!skill && (
            <details onToggle={(event) => setExpanded(event.currentTarget.open)}>
              <summary className="cursor-pointer font-medium">
                Attempts by session · {attempts.length}
              </summary>
              {expanded && <Attempts attempts={attempts} />}
            </details>
          )}
        </>
      )}
    </div>
  );
}

export function WeeklyActions({ harness: initial, sessions, skill }: WeeklyActionsProps) {
  const [harness, setHarness] = useState(initial);
  const [report, setReport] = useState<SessionActionReport>();
  const [reading, setReading] = useState(false);
  const readActions = useAppStore((s) => s.readSessionActions);
  const addToast = useAppStore((s) => s.addToast);
  async function check() {
    setReading(true);
    setReport(undefined);
    try {
      setReport(await readActions(harness, { project_path: skill?.project ?? null, sessions }));
    } catch {
      addToast({ type: "error", title: "Couldn’t check local sessions" });
    }
    setReading(false);
  }

  return (
    <PageSection
      title="PRs and pushes in the last 7 days"
      meta={
        <>
          {skill && skill.agents.length > 1 && (
            <SelectControl
              ariaLabel="Agent for PRs and pushes"
              value={harness}
              items={skill.agents.map((value) => ({ value, label: agentDisplayName(value) }))}
              disabled={reading}
              onValueChange={(value) => {
                setHarness(value);
                setReport(undefined);
              }}
            />
          )}
          <Button variant="outline" size="sm" disabled={reading} onClick={check}>
            {reading ? "Checking…" : report ? "Check again" : "Check local sessions"}
          </Button>
        </>
      }
    >
      {report ? (
        <ActionResults report={report} harness={harness} skill={skill} />
      ) : (
        <p className="text-small text-text-secondary">
          {skill
            ? `See how often ${agentDisplayName(harness)} used this skill before opening a PR or pushing changes ${skill.project ? "in this project" : "across all projects"}.`
            : `See which skills ${agentDisplayName(harness)} used before opening a PR or pushing changes.`}
        </p>
      )}
    </PageSection>
  );
}
