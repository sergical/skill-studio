import { useReducer, useState } from "react";
import { Button, Input } from "@skill-studio/ui";
import {
  HARNESS_CATALOG,
  LISTING_STATE_LABEL,
  agentDisplayName,
  homeRelativePath,
  historyNote,
  worktreesLast,
} from "@skill-studio/lib";
import type {
  HarnessListing,
  ListingEntry,
  ListingReport,
  ListingRequest,
  ListingState,
  SkillHistory,
  SkillSnapshot,
} from "@skill-studio/lib";
import { useClientRows } from "../../hooks/useClientRows";
import { AgentTabs } from "./AgentTabs";
import { CompareClients } from "./CompareClients";
import { PageSection } from "../Shell/PageSection";
import { PageShell } from "../Shell/PageShell";
import { CopyTextButton } from "../ui/CopyTextButton";
import { ClippedTooltip, RichTooltipScope } from "../ui/RichTooltip";
import { SelectControl } from "../ui/SelectControl";
import { TooltipControl } from "../ui/TooltipControl";
import { ClientConfiguration } from "./ClientConfiguration";
import {
  agentUses30Days,
  entrySource,
  folderCounts,
  hasAssumedClaudeWindow,
  hasBudgetEstimate,
  listedEntries,
  sourceCounts,
} from "./client-allocation";
import { currentListingRequest, useListingReport } from "../../hooks/useStoreReports";
import { listingReportKey, useAppStore } from "../../store/appStore";

const STATE_CLASS = {
  described: "text-text-primary",
  truncated: "text-text-secondary",
  name_and_path: "text-text-primary",
  name_only: "text-text-tertiary",
  omitted: "text-warning",
  hidden: "text-text-quaternary",
} satisfies Record<ListingState, string>;

const GRID = "[grid-template-columns:minmax(0,1fr)_96px_96px_96px_76px] gap-x-3 px-3";
const GLOBAL = "global";
/** One row of the box that holds the tools for digging further. */
const DISCLOSURE = "px-3 py-2";
const STATE_ORDER = {
  omitted: 0,
  name_only: 1,
  truncated: 2,
  name_and_path: 3,
  described: 4,
  hidden: 5,
} satisfies Record<ListingState, number>;

const hasDescription = (state: ListingState | undefined) =>
  state === "described" || state === "truncated";

/** One entry per deployment: Codex keeps same-name skills from different paths. */
const entryKey = (entry: ListingEntry) => `${entry.name}\u0000${entry.path ?? ""}`;

/** Any difference the model would see: state or description length. */
const differs = (now: ListingEntry, tried: ListingEntry | undefined) =>
  tried !== undefined &&
  (tried.state !== now.state || tried.shown_description_chars !== now.shown_description_chars);

function scopeKey(row: HarnessListing): string {
  return row.scope.scope === "global" ? GLOBAL : row.scope.project;
}

function listingRequest(scope: string): ListingRequest {
  return currentListingRequest(scope === GLOBAL ? null : scope);
}

/** Simulators for the settings supported by the native listing request. */
const BUDGET_INPUTS = new Map<
  string,
  {
    label: string;
    placeholder: string;
    request: (value: number) => Partial<ListingRequest> | null;
  }
>([
  [
    "skillListingBudgetFraction",
    {
      label: "Try a budget, in percent of the context window",
      placeholder: "2 (percent)",
      request: (value) => (value <= 100 ? { claude_budget_fraction: value / 100 } : null),
    },
  ],
  [
    "skills.max_context_tokens",
    {
      label: "Try skills.max_context_tokens",
      placeholder: "8000 (tokens)",
      request: (value) =>
        Math.round(value) > 0 ? { codex_max_context_tokens: Math.round(value) } : null,
    },
  ],
]);

function StateText({ state }: { state: ListingState | null | undefined }) {
  if (!state) return <span className="text-caption text-text-quaternary">-</span>;
  return <span className={`text-caption ${STATE_CLASS[state]}`}>{LISTING_STATE_LABEL[state]}</span>;
}

const TIER_LABEL = {
  all_described: "Every description fits",
  descriptions_shortened: "Descriptions are shortened",
  names_only: "Names only, some skills left out",
  descriptions_off: "Lists names and paths, not descriptions",
} satisfies Record<NonNullable<HarnessListing["thresholds"]>["tier"], string>;

function ClientReference({ harness }: { harness: string }) {
  const client = HARNESS_CATALOG.find((item) => item.id === harness);
  if (!client?.verifiedVisibility.length) return null;
  return (
    <details className={DISCLOSURE}>
      <summary className="cursor-pointer text-small">
        How {agentDisplayName(client.id)} lists skills
      </summary>
      {client.verifiedVisibility.map((reference) => (
        <div key={reference.revision} className="mt-3 space-y-1 text-small">
          <p className="text-caption text-text-tertiary">
            Verified in {agentDisplayName(client.id)}{" "}
            {/^[a-f0-9]{40}$/.test(reference.revision) ? (
              <TooltipControl content={[{ text: reference.revision, mono: true }]}>
                <span>source revision {reference.revision.slice(0, 8)}</span>
              </TooltipControl>
            ) : (
              reference.revision
            )}
          </p>
          <p>{reference.exposure}</p>
          {reference.savedListing && (
            <p className="text-text-secondary">Session format · {reference.savedListing}</p>
          )}
          <div className="flex flex-wrap gap-x-3 text-caption">
            {reference.sources.map((source) => {
              if (!source.startsWith("https://")) return null;
              const url = new URL(source);
              return (
                <a
                  href={source}
                  key={source}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="text-accent hover:underline"
                >
                  {url.hostname === "github.com"
                    ? `Source · ${url.pathname.split("/").pop()}`
                    : `${agentDisplayName(client.id)} documentation`}
                </a>
              );
            })}
          </div>
        </div>
      ))}
    </details>
  );
}

function Summary({ row, budget }: { row: HarnessListing; budget: number }) {
  const sources = Object.entries(sourceCounts(listedEntries(row))).filter(([, n]) => n > 0);
  return (
    <div className="flex flex-col gap-1 text-small text-text-secondary">
      <p className="m-0">
        Skills from{" "}
        {sources.map(([source, n]) => `${source.toLowerCase()}s ${n.toLocaleString()}`).join(" · ")}
      </p>
      <p className="m-0">
        Budget {budget.toLocaleString()} {row.budget_unit}.{" "}
        {!row.thresholds && `The full skill list is ${row.full_size.toLocaleString()}. `}
        {row.budget_source}.
      </p>
      {row.description_char_limit != null && (
        <p className="m-0">
          Per-skill limit {row.description_char_limit.toLocaleString()} characters
          {row.description_limit_setting ? (
            <>
              {" "}
              (<code>{row.description_limit_setting.key}</code>)
            </>
          ) : (
            ", fixed"
          )}
          .
        </p>
      )}
      {row.context_window_tokens !== null && (
        <p className="m-0">
          {hasAssumedClaudeWindow(row)
            ? `Estimate assumes ${row.context_window_tokens.toLocaleString()} tokens because the model window is unknown.`
            : `Context window ${row.context_window_tokens.toLocaleString()} tokens, from ${row.context_source}.`}
        </p>
      )}
      {row.thresholds && (
        <section
          aria-label="Skill list tier"
          className="mt-1 flex max-w-[68ch] flex-col gap-1 rounded-md border border-border-subtle p-3"
        >
          <p className="m-0 text-body text-text-primary">{TIER_LABEL[row.thresholds.tier]}</p>
          <p className="m-0 tabular-nums">
            Full skill list {row.thresholds.full_cost.toLocaleString()} {row.budget_unit}
            {row.thresholds.tier !== "descriptions_off" &&
              `. Names and paths only ${row.thresholds.names_only_cost.toLocaleString()}`}
            , of which the skill roots table is {row.thresholds.roots_table_cost.toLocaleString()}.
          </p>
          <p className="m-0">{row.thresholds.summary}</p>
        </section>
      )}
      {row.notes.map((note) => (
        <p key={note} className="m-0 text-caption text-text-tertiary">
          {note}
        </p>
      ))}
    </div>
  );
}

function SettingCard({ row, tried }: { row: HarnessListing; tried: HarnessListing | null }) {
  const setting = (tried ?? row).setting;
  if (!setting) return null;
  const file = setting.chezmoi_source ?? setting.file;
  return (
    <section
      aria-label="Setting to paste"
      className="flex flex-col gap-2 rounded-md border border-border-subtle p-3 text-small"
    >
      <p className="m-0 text-text-secondary">
        Example override for <code>{setting.key}</code>. Its configuration source is{" "}
        <code className="break-all">{file}</code>.
      </p>
      {setting.chezmoi_source && (
        <p className="m-0 text-caption text-text-tertiary">
          chezmoi manages <code className="break-all">{setting.file}</code>. An edit there is undone
          by the next chezmoi apply.
        </p>
      )}
      <div className="flex items-start gap-2">
        <pre className="m-0 min-w-0 flex-1 overflow-x-auto rounded-sm bg-bg-secondary px-2 py-1 text-caption">
          {setting.snippet}
        </pre>
        <CopyTextButton
          text={setting.snippet}
          label="Copy"
          className="rounded-sm px-2 text-text-secondary"
        />
      </div>
    </section>
  );
}

function EntryRow({
  entry,
  tried,
  scanOnly,
  showPath,
  hasRecording,
  onOpen,
}: {
  entry: ListingEntry;
  tried: ListingEntry | undefined;
  scanOnly: boolean;
  /** Off when every skill sits in the one folder the summary already names. */
  showPath: boolean;
  hasRecording: boolean;
  onOpen?: () => void;
}) {
  const changed = differs(entry, tried);
  const name = (
    <span className="min-w-0 truncate text-body text-text-primary">
      {onOpen ? (
        <Button
          size="sm"
          variant="ghost"
          className="max-w-full justify-start px-0"
          onClick={onOpen}
        >
          {entry.name}
        </Button>
      ) : (
        entry.name
      )}
      {(entry.plugin || !entry.scanned) && (
        <span className="text-caption text-text-tertiary">
          {" "}
          · {entry.plugin ?? entrySource(entry)}
        </span>
      )}
      {entry.hidden_reason && (
        <span className="text-caption text-text-tertiary"> ({entry.hidden_reason})</span>
      )}
      {entry.invocation_mismatch && (
        <TooltipControl content="Manual-only in Claude Code, but Codex lists it: Codex has a setting of its own. Choose User only under Invocation on the skill's page to change both.">
          <span className="text-caption text-destructive-text"> (manual-only in Claude Code)</span>
        </TooltipControl>
      )}
    </span>
  );
  const pathAndSession = (
    <span className="truncate text-caption text-text-secondary">
      {showPath && entry.path && homeRelativePath(entry.path)}
      {hasRecording && entry.observed && (
        <span className="block">Last session · {LISTING_STATE_LABEL[entry.observed]}</span>
      )}
    </span>
  );
  return (
    <li
      aria-label={entry.name}
      data-changed={changed || undefined}
      className={`grid min-h-8 items-center ${scanOnly ? "grid-cols-[minmax(8rem,1fr)_minmax(0,2fr)] gap-3" : GRID} ${changed ? "bg-bg-hover" : ""}`}
    >
      {/* The scan-only row shows the path, or the summary names the one folder; the budget
          preview has no room for it, so the name carries it there. */}
      {!scanOnly && entry.path ? (
        <TooltipControl content={[{ text: homeRelativePath(entry.path), mono: true }]}>
          {name}
        </TooltipControl>
      ) : (
        name
      )}
      {scanOnly ? (
        showPath && entry.path ? (
          <ClippedTooltip content={homeRelativePath(entry.path)} mono>
            {pathAndSession}
          </ClippedTooltip>
        ) : (
          pathAndSession
        )
      ) : (
        <>
          <StateText state={entry.state} />
          {tried ? <StateText state={tried.state} /> : <span />}
          <StateText state={hasRecording ? entry.observed : null} />
          <span className="text-right text-caption tabular-nums text-text-tertiary">
            {entry.shown_description_chars.toLocaleString()}
            {tried && tried.shown_description_chars !== entry.shown_description_chars && (
              <> → {tried.shown_description_chars.toLocaleString()}</>
            )}
          </span>
        </>
      )}
    </li>
  );
}

/** A prompt for the user's agent: it can read the same report through the Skill Studio MCP. */
function parkPrompt(agent: string, names: string[]) {
  return `Use the Skill Studio MCP listing tool to check which skills ${agent} lists by name only or not at all. Then help me decide which to park so the rest fit in the list. They are: ${names.join(", ")}.`;
}

/** The skills past the line: the ones this agent knows by name only, or not at all. Without a
 * budget estimate on a known model window, nothing can be called cut. */
function DontFit({
  row,
  history,
  open,
  canOpen,
}: {
  row: HarnessListing;
  history: SkillHistory;
  open: (entry: ListingEntry) => void;
  canOpen: (entry: ListingEntry) => boolean;
}) {
  const [all, setAll] = useState(false);
  // This agent's own uses: another agent's uses say nothing about what this one needs.
  const uses = agentUses30Days(history, row.harness);
  const out = row.entries.filter((e) => e.state === "name_only" || e.state === "omitted");
  if (uses) out.sort((a, b) => (uses.get(a.name) ?? 0) - (uses.get(b.name) ?? 0));
  if (!out.length || !hasBudgetEstimate(row)) return null;
  const shown = all ? out : out.slice(0, 8);
  const prompt = parkPrompt(
    agentDisplayName(row.harness),
    out.map((entry) => entry.name),
  );
  return (
    <PageSection
      title={`Don’t fit · ${out.length}`}
      meta={
        <>
          <span>{historyNote(history, row.harness) ?? "Fewest uses in 30 days first"}</span>
          <CopyTextButton
            variant="ghost"
            className="-mr-2.5"
            label="Copy agent prompt"
            text={prompt}
          />
        </>
      }
    >
      <ul aria-label="Skills that don’t fit" className="border-t border-border-subtle">
        {shown.map((entry) => (
          <li
            key={entryKey(entry)}
            className="grid min-h-9 grid-cols-[minmax(0,1fr)_auto_5.5rem] items-center gap-3 border-b border-border-subtle"
          >
            {canOpen(entry) ? (
              <Button
                size="sm"
                variant="ghost"
                className="-ml-2.5 max-w-[calc(100%+0.625rem)] justify-start truncate text-body font-normal"
                onClick={() => open(entry)}
              >
                {entry.name}
              </Button>
            ) : (
              <span className="truncate text-body">{entry.name}</span>
            )}
            <span
              className={`text-small ${entry.state === "omitted" ? "text-warning" : "text-text-secondary"}`}
            >
              {LISTING_STATE_LABEL[entry.state]}
            </span>
            <span
              className={`text-right text-small tabular-nums ${uses?.get(entry.name) ? "text-text-secondary" : "text-text-tertiary"}`}
            >
              {uses &&
                `${(uses.get(entry.name) ?? 0).toLocaleString()} ${uses.get(entry.name) === 1 ? "use" : "uses"}`}
            </span>
          </li>
        ))}
      </ul>
      {out.length > shown.length && (
        <Button size="sm" variant="ghost" className="mt-1 -ml-2.5" onClick={() => setAll(true)}>
          Show all {out.length}
        </Button>
      )}
    </PageSection>
  );
}

interface ListingViewProps {
  snapshot: SkillSnapshot | undefined;
  initialHarness?: string;
  initialScope?: string;
}

interface BudgetComparisonProps {
  row: HarnessListing;
  tried: HarnessListing | null;
  changes: ListingEntry[];
  triedByKey: Map<string, ListingEntry>;
  onlyChanges: boolean;
  onToggle: () => void;
  onTry: (request: Partial<ListingRequest>) => void;
}

function BudgetComparison({
  row,
  tried,
  changes,
  triedByKey,
  onlyChanges,
  onToggle,
  onTry,
}: BudgetComparisonProps) {
  const [budgetText, setBudgetText] = useState("");
  const budgetInput = row.setting && BUDGET_INPUTS.get(row.setting.key);
  const value = Number(budgetText);
  const trial =
    budgetInput && Number.isFinite(value) && value > 0 ? budgetInput.request(value) : null;
  if (!budgetInput) return null;
  const gained = changes.filter(
    (e) => !hasDescription(e.state) && hasDescription(triedByKey.get(entryKey(e))?.state),
  ).length;
  const wholeDifference = tried
    ? tried.entries.filter((e) => e.state === "described").length -
      row.entries.filter((e) => e.state === "described").length
    : 0;
  const lost = changes.filter(
    (e) => hasDescription(e.state) && !hasDescription(triedByKey.get(entryKey(e))?.state),
  ).length;
  return (
    <details className={DISCLOSURE}>
      <summary className="cursor-pointer text-small">Preview a different budget</summary>
      <p className="my-2 text-caption text-text-secondary">
        An estimate only. To change the budget, edit it under {agentDisplayName(row.harness)}{" "}
        settings.
      </p>
      <form
        className="flex flex-wrap items-center gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          if (trial) onTry(trial);
        }}
      >
        <label htmlFor="listing-budget" className="text-small text-text-secondary">
          {budgetInput.label}
        </label>
        <Input
          id="listing-budget"
          placeholder={budgetInput.placeholder}
          inputMode="decimal"
          value={budgetText}
          onChange={(event) => setBudgetText(event.target.value)}
          className="w-40"
        />
        <Button
          type="submit"
          variant="outline"
          size="sm"
          className="rounded-sm px-2"
          disabled={!trial}
        >
          Compare
        </Button>
        {tried && (
          <>
            <span className="text-small text-text-secondary">
              At {tried.budget?.toLocaleString()} {tried.budget_unit},{" "}
              {wholeDifference !== 0 ? (
                <strong className="text-text-primary">
                  {Math.abs(wholeDifference)} {wholeDifference > 0 ? "more" : "fewer"} fit in full.
                </strong>
              ) : (
                <>
                  {changes.length} {changes.length === 1 ? "entry changes" : "entries change"}.
                </>
              )}
              {gained > 0 && <> {gained} gain a description.</>}
              {lost > 0 && <> {lost} lose a description.</>}
            </span>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="rounded-sm px-2 text-text-secondary"
              aria-pressed={onlyChanges}
              onClick={onToggle}
            >
              {onlyChanges ? "Show all" : "Show only changes"}
            </Button>
          </>
        )}
      </form>
      {tried && (
        <div className="mt-3">
          <SettingCard row={row} tried={tried} />
        </div>
      )}
    </details>
  );
}

interface ListingFilters {
  query: string;
  limit: number;
  tryRequest: Partial<ListingRequest> | null;
  onlyChanges: boolean;
  showHidden: boolean;
}
const INITIAL_FILTERS: ListingFilters = {
  query: "",
  limit: 25,
  tryRequest: null,
  onlyChanges: false,
  showHidden: false,
};
function updateFilters(current: ListingFilters, patch: Partial<ListingFilters>): ListingFilters {
  return { ...current, ...patch };
}

export function ListingView({ snapshot, initialHarness, initialScope }: ListingViewProps) {
  const [selected, setSelected] = useState(initialHarness);
  const openSkill = useAppStore((s) => s.openSkill);
  const [scope, setScope] = useState(initialScope ?? GLOBAL);
  const [{ query, limit, tryRequest, onlyChanges, showHidden }, change] = useReducer(
    updateFilters,
    INITIAL_FILTERS,
  );
  const refreshListing = useAppStore((s) => s.refreshListing);
  const base = listingRequest(scope);
  const comparison = tryRequest && { ...base, ...tryRequest };
  const current = useListingReport(
    scope === GLOBAL ? null : scope,
    String(snapshot?.skills_revision ?? ""),
  );
  const compared = useAppStore((s) =>
    comparison ? s.listingReports[listingReportKey(comparison)] : undefined,
  );

  const clients = useClientRows(current?.data?.listings.filter((r) => scopeKey(r) === scope) ?? []);
  const harness = clients.find((r) => r.harness === selected)?.harness ?? clients[0]?.harness ?? "";
  const byPath = new Map(
    snapshot?.skills.flatMap((skill) =>
      skill.deployments.map((d) => [d.path, skill.name] as const),
    ),
  );
  const pick = (report: ListingReport | undefined) =>
    report?.listings.find((r) => r.harness === harness && scopeKey(r) === scope) ?? null;
  const row = pick(current?.data);
  const tried = pick(compared?.data);
  const refreshing =
    (current?.refreshing ?? true) || (comparison !== null && (compared?.refreshing ?? true));
  const error = compared?.error ?? current?.error;
  const triedByKey = new Map(tried?.entries.map((e) => [entryKey(e), e]) ?? []);
  const changes = row?.entries.filter((e) => differs(e, triedByKey.get(entryKey(e)))) ?? [];
  const hiddenCount = row?.entries.filter((e) => e.state === "hidden").length ?? 0;
  const stateChanges = (entry: ListingEntry) => {
    const next = triedByKey.get(entryKey(entry));
    return Number(next !== undefined && next.state !== entry.state);
  };
  const shown = (onlyChanges && tried ? changes : (row?.entries ?? []))
    .filter(
      (e) =>
        (showHidden || e.state !== "hidden") &&
        (e.name + " " + entrySource(e) + " " + (e.plugin ?? "") + " " + (e.path ?? ""))
          .toLowerCase()
          .includes(query.toLowerCase()),
    )
    .sort(
      (a, b) => stateChanges(b) - stateChanges(a) || STATE_ORDER[a.state] - STATE_ORDER[b.state],
    );
  const harnesses = clients.map((r) => ({
    value: r.harness,
    label: agentDisplayName(r.harness),
  }));
  const scopes = [
    { value: GLOBAL, label: "Global" },
    ...worktreesLast(snapshot?.project_folders ?? [], snapshot?.project_repos).map((p) => ({
      value: p,
      label: p,
    })),
  ];
  const preview = row?.evidence === "preview";
  const manyFolders = row ? folderCounts(listedEntries(row)).length > 1 : false;

  const skillList = (
    <>
      <Input
        aria-label="Find an entry"
        placeholder={
          !preview ? "Search by name or path" : "Search by name, plugin, source, or path"
        }
        value={query}
        onChange={(event) => {
          change({ query: event.target.value, limit: 25 });
        }}
        className={preview ? "my-2" : "mb-2"}
      />

      {preview && (
        <div
          className={`grid h-8 items-center border-b border-border-subtle text-caption text-text-tertiary ${GRID}`}
        >
          <span>Skill</span>
          <span>Now</span>
          <span>{tried ? "At new budget" : ""}</span>
          <span>{row?.observed_session ? "Last session" : ""}</span>
          <span className="text-right">Characters</span>
        </div>
      )}
      <RichTooltipScope>
        <ul aria-label="Skill list" className="m-0 list-none p-0">
          {shown.slice(0, limit).map((entry) => {
            const owner = entry.path && byPath.get(entry.path);
            return (
              <EntryRow
                key={entryKey(entry)}
                entry={entry}
                tried={triedByKey.get(entryKey(entry))}
                scanOnly={!preview}
                showPath={manyFolders}
                hasRecording={Boolean(row?.observed_session)}
                onOpen={
                  owner && entry.path
                    ? () =>
                        openSkill(owner, entry.path ?? undefined, undefined, {
                          kind: "listing",
                          harness,
                          scope,
                        })
                    : undefined
                }
              />
            );
          })}
        </ul>
      </RichTooltipScope>
      {!shown.length && <p className="my-2 text-small text-text-secondary">No matching entries.</p>}
      {shown.length > limit && (
        <Button
          size="sm"
          variant="ghost"
          className={preview ? undefined : "-ml-2.5"}
          onClick={() => change({ limit: limit + 25 })}
        >
          Show more ({limit} of {shown.length})
        </Button>
      )}
      {hiddenCount > 0 && !onlyChanges && (
        <Button
          variant="ghost"
          size="sm"
          className={`mt-1 rounded-sm px-2 text-text-secondary ${preview ? "" : "-ml-2"}`}
          aria-pressed={showHidden}
          onClick={() => change({ showHidden: !showHidden })}
        >
          {showHidden ? "Hide hidden skills" : `Show ${hiddenCount} hidden skills`}
        </Button>
      )}
    </>
  );

  return (
    <PageShell
      title="Agents"
      refreshing={refreshing}
      toolbar={<AgentTabs tab="listing" harness={harness} />}
      actions={
        <>
          <Button
            size="sm"
            variant="ghost"
            disabled={refreshing}
            onClick={() => {
              refreshListing(base);
              if (comparison) refreshListing(comparison);
            }}
          >
            Reload from disk
          </Button>
          <SelectControl
            value={harness}
            onValueChange={(value) => {
              setSelected(value);
              change(INITIAL_FILTERS);
            }}
            items={harnesses}
            ariaLabel="Agent"
            disabled={!harnesses.length}
          />
          <SelectControl
            value={scope}
            onValueChange={(value) => {
              setScope(value);
              change(INITIAL_FILTERS);
            }}
            items={scopes}
            ariaLabel="Scope"
          />
        </>
      }
    >
      <p className="m-0 text-small text-text-tertiary">
        Estimated from skill folders and recorded sessions on this Mac. Skill Studio does not ask
        MCP servers for the skills they serve.
      </p>
      {error && (
        <p role="alert" className="m-0 text-small text-destructive-text">
          {error}
        </p>
      )}
      {!row ? (
        current?.data && (
          <p className="m-0 text-small text-text-secondary">
            {harnesses.length || !snapshot
              ? "Skill Studio has no skill list for this agent in this scope yet. Its recorded uses are on the What it used tab."
              : "None of the agents you turned on has a skill list Skill Studio can read. Turn on more agents in Settings."}
          </p>
        )
      ) : (
        <div className="flex flex-col gap-8">
          <ClientConfiguration
            row={row}
            onSaved={() => {
              change({ tryRequest: null, onlyChanges: false });
              refreshListing(base);
            }}
          />
          {preview && row.budget !== null && (
            <DontFit
              row={row}
              history={snapshot ?? { invocations: [] }}
              open={(entry) => {
                const owner = entry.path && byPath.get(entry.path);
                if (owner && entry.path)
                  openSkill(owner, entry.path, undefined, { kind: "listing", harness, scope });
              }}
              canOpen={(entry) => Boolean(entry.path && byPath.get(entry.path))}
            />
          )}
          {preview ? (
            /* The tools for digging further share one box, one row each. */
            <div className="flex flex-col divide-y divide-border-subtle rounded-md border border-border-subtle">
              <details key={scope + harness + "entries"} className={DISCLOSURE}>
                <summary className="cursor-pointer text-small">Every skill</summary>
                {skillList}
              </details>
              {row.budget !== null && (
                <BudgetComparison
                  key={scope + harness}
                  row={row}
                  tried={tried}
                  changes={changes}
                  triedByKey={triedByKey}
                  onlyChanges={onlyChanges}
                  onToggle={() => change({ onlyChanges: !onlyChanges })}
                  onTry={(request) => {
                    change({ tryRequest: request });
                    refreshListing({ ...base, ...request });
                  }}
                />
              )}
              <CompareClients row={row} clients={clients} />
              {row.budget !== null && (
                <details className={DISCLOSURE}>
                  <summary className="cursor-pointer text-small">
                    How the estimate was calculated
                  </summary>
                  <div className="mt-3 mb-1 flex flex-col gap-3">
                    <Summary row={row} budget={row.budget} />
                  </div>
                </details>
              )}
              <ClientReference key={row.harness} harness={row.harness} />
            </div>
          ) : (
            <>
              <PageSection title="Skills">{skillList}</PageSection>
              <div className="flex flex-col divide-y divide-border-subtle rounded-md border border-border-subtle empty:hidden">
                <CompareClients row={row} clients={clients} />
                <ClientReference key={row.harness} harness={row.harness} />
              </div>
            </>
          )}
        </div>
      )}
    </PageShell>
  );
}
