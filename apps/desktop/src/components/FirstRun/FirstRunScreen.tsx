// ============================================================================
// Skill Studio - FirstRunScreen
// Shown once, before the app's normal chrome, when the registry's
// `harnesses` key is absent (see App.tsx). Detects harnesses off the UI
// thread (useFirstRun.ts's `useFirstRunScreen`), lets the user keep or
// remove a row and choose whether to search harness history for project
// folders, and saves the choice so the next launch skips this screen. Nothing
// here decides what a row means - the `HarnessDetection` state comes
// straight from the core; this component only renders it and collects the
// keep/remove choice.
// ============================================================================

import { useSyncExternalStore } from "react";
import { Dithering } from "@paper-design/shaders-react";
import { Check, Info } from "lucide-react";
import { HARNESS_CATALOG, agentDisplayName } from "@skill-studio/lib";
import { Button, Checkbox, Switch } from "@skill-studio/ui";
import type {
  AgentId,
  HarnessDetection,
  RequirementCheck,
  RequirementState,
} from "@skill-studio/lib";
import {
  continueIsBlocked,
  useFirstRunGate,
  useFirstRunScreen,
  useRequirements,
} from "../../hooks/useFirstRun";
import { HarnessIcon } from "../ui/HarnessIcon";
import { RichTooltip } from "../ui/RichTooltip";

interface FirstRunScreenProps {
  onComplete: () => void;
}

const TELEMETRY_HELP =
  "Counts say which features you use, which agents you have, and if you used Skill Studio this week. No ID, skill or project names, contents, files, paths or prompts. Agents can also send written feedback through Sentry without asking each time. Change it in Settings.";

const NO_SESSIONS = "No sessions yet";

/** The only thing a user needs from a found row's state: will Activity show
 * anything for this agent. `used` already answers that by being kept, so it
 * gets no secondary text. Agents not found are listed apart, on one line. */
function secondaryText(row: HarnessDetection): string | null {
  if (row.executable_on_path === false) return "Not on PATH";
  switch (row.state) {
    case "used":
    case "not_found":
      return null;
    case "installed":
    case "configured":
      return NO_SESSIONS;
    case "data_only":
      return "Settings found, command not on PATH";
  }
}

interface FirstRunAgent {
  name: string;
  icon: string;
  rows: HarnessDetection[];
}

/** People install one Grok Build. Its desktop app (`cursor`) and terminal app (`grok-build`) keep
 * their own IDs, because each reads its own folders; Settings can turn them on apart. */
const GROK_BUILD_IDS = new Set(["cursor", "grok-build"]);

function groupIntoAgents(rows: HarnessDetection[]): FirstRunAgent[] {
  const agents = new Map<string, FirstRunAgent>();
  for (const row of rows) {
    const grok = GROK_BUILD_IDS.has(row.id);
    const name = grok ? "Grok Build" : agentDisplayName(row.id);
    const agent = agents.get(name);
    if (agent) agent.rows.push(row);
    else agents.set(name, { name, icon: grok ? "cursor" : row.id, rows: [row] });
  }
  return [...agents.values()];
}

/** The app that is furthest along speaks for the agent: used, then ready to run, then not on PATH. */
function agentSecondaryText(agent: FirstRunAgent): string | null {
  const texts = agent.rows.map(secondaryText);
  if (texts.includes(null)) return null;
  return texts.includes(NO_SESSIONS) ? NO_SESSIONS : texts[0];
}

function isCatalogAgent(id: string): id is AgentId {
  return HARNESS_CATALOG.some((row) => row.id === id);
}

function AgentMark({ id, muted }: { id: string; muted?: boolean }) {
  return isCatalogAgent(id) ? <HarnessIcon harness={id} size={16} muted={muted} /> : null;
}

/** Renders nothing until the saved-choice check resolves, and skips straight
 * to `onComplete` when a choice already exists, so a returning user never
 * sees this screen flash on launch. */
export function FirstRunGate({ onComplete }: FirstRunScreenProps) {
  const { showScreen } = useFirstRunGate(onComplete);

  if (showScreen !== true) return null;
  return <FirstRunScreenBody onComplete={onComplete} />;
}

function FirstRunScreenBody({ onComplete }: FirstRunScreenProps) {
  const {
    rows,
    kept,
    toggleRows,
    searchProjectFolders,
    setSearchProjectFolders,
    telemetryEnabled,
    setTelemetryEnabled,
    error,
    saveError,
    saving,
    telemetryReady,
    continue: onContinue,
  } = useFirstRunScreen(onComplete);
  const requirements = useRequirements();
  const found =
    rows != null ? groupIntoAgents(rows.filter((row) => row.state !== "not_found")) : null;
  const missing =
    rows != null
      ? groupIntoAgents(rows.filter((row) => row.state === "not_found")).filter(
          (agent) => !found?.some((other) => other.name === agent.name),
        )
      : null;

  return (
    <div className="flex h-full w-full">
      <WelcomeArt />
      <div className="flex min-w-0 flex-1 flex-col pb-8">
        <div data-tauri-drag-region className="h-9 shrink-0" />
        <div className="mt-auto min-h-0 overflow-y-scroll pl-10 gutter-pr-10">
          <div className="mx-auto w-full max-w-md space-y-6 pb-5">
            <div className="space-y-1.5">
              <h1 className="text-xl font-semibold text-balance">Set up Skill Studio</h1>
              <RequirementsSummary requirements={requirements} />
            </div>

            <MissingRequirements checks={requirements.checks} />

            <section aria-labelledby="agents-title" className="space-y-3">
              <h2 id="agents-title" className="text-sm font-semibold">
                Choose your agents
              </h2>

              {error != null && (
                <p role="alert" className="text-sm text-destructive">
                  {error}
                </p>
              )}

              {rows == null && error == null && (
                <p role="status" className="text-sm text-text-secondary">
                  Looking for agents on this Mac…
                </p>
              )}

              {found != null && found.length === 0 && (
                <p className="text-sm text-text-secondary">No agents found on this Mac.</p>
              )}

              {found != null && found.length > 0 && (
                <ul
                  aria-label="Agents found on this Mac"
                  className="divide-y divide-border rounded-md border border-border"
                >
                  {found.map((agent) => {
                    const secondary = agentSecondaryText(agent);
                    const secondaryId = secondary != null ? `${agent.icon}-secondary` : undefined;
                    return (
                      <li key={agent.name} className="flex min-h-10 items-center gap-3 pr-3.5">
                        <label className="flex min-w-0 flex-1 cursor-pointer items-center gap-3 self-stretch py-2 pl-3.5">
                          <Checkbox
                            checked={agent.rows.every((row) => kept.has(row.id))}
                            onCheckedChange={(checked) =>
                              toggleRows(
                                agent.rows.map((row) => row.id),
                                checked === true,
                              )
                            }
                            aria-describedby={secondaryId}
                          />
                          <AgentMark id={agent.icon} />
                          <span className="min-w-0 truncate text-sm font-medium">{agent.name}</span>
                        </label>
                        {secondary != null && (
                          <span id={secondaryId} className="shrink-0 text-sm text-muted-foreground">
                            {secondary}
                          </span>
                        )}
                      </li>
                    );
                  })}
                </ul>
              )}

              {missing != null && missing.length > 0 && (
                <p className="flex flex-wrap items-center gap-x-3 gap-y-1 text-sm text-muted-foreground">
                  <span>Not found:</span>
                  {missing.map((agent) => (
                    <span key={agent.name} className="inline-flex items-center gap-1.5">
                      <AgentMark id={agent.icon} muted />
                      {agent.name}
                    </span>
                  ))}
                </p>
              )}
            </section>
          </div>
        </div>
        {/* The switches stay out of the scroll: Continue accepts them, so they must be in view.
            Text that scrolls under them fades out instead of stopping mid-line. At the end of the
            scroll the fade covers only the content's own bottom padding. */}
        <div className="relative mb-auto flex shrink-0 flex-col items-center gap-3 px-10 before:pointer-events-none before:absolute before:inset-x-0 before:bottom-full before:h-5 before:bg-linear-to-t before:from-bg-primary before:to-transparent">
          <div className="mb-2 w-full max-w-md space-y-3 pt-1">
            <label className="flex cursor-pointer items-center justify-between gap-3">
              <span className="text-sm">
                Use agent history to find projects and count skill uses
              </span>
              <Switch checked={searchProjectFolders} onCheckedChange={setSearchProjectFolders} />
            </label>

            <div className="flex items-center gap-1">
              <label htmlFor="telemetry-switch" className="min-w-0 cursor-pointer text-sm">
                Send crash reports, timings and anonymous usage counts
              </label>
              <RichTooltip
                content={<p className="max-w-72 py-1 text-pretty">{TELEMETRY_HELP}</p>}
                delay={100}
                closeOnClick={false}
              >
                <Button
                  variant="ghost"
                  size="icon-xs"
                  className="-my-0.5 text-muted-foreground [&_svg]:size-3.5!"
                  aria-label="What this sends"
                >
                  <Info aria-hidden="true" />
                </Button>
              </RichTooltip>
              <Switch
                id="telemetry-switch"
                className="ml-auto"
                checked={telemetryEnabled}
                onCheckedChange={setTelemetryEnabled}
                disabled={!telemetryReady}
                aria-describedby="telemetry-help"
              />
              <p id="telemetry-help" className="sr-only">
                {TELEMETRY_HELP}
              </p>
            </div>
          </div>
          {saveError != null && (
            <p
              role="alert"
              tabIndex={0}
              className="max-h-24 w-full max-w-md select-text overflow-y-auto text-sm break-words text-destructive focus-visible:outline-2 focus-visible:outline-accent"
            >
              {saveError}
            </p>
          )}
          <Button
            onClick={onContinue}
            busy={saving}
            disabled={continueIsBlocked({ rows, error, saving, telemetryReady, saveError })}
            className="w-full max-w-md"
          >
            Continue
          </Button>
        </div>
      </div>
    </div>
  );
}

const STATE_WORDS = {
  ready: "Ready",
  missing: "Not installed",
  too_old: "Too old",
  not_signed_in: "Not signed in",
  unreachable: "Not reachable",
  not_checked: "Not checked",
} satisfies Record<RequirementState, string>;

type Requirements = ReturnType<typeof useRequirements>;

/** One line while nothing needs a fix; `MissingRequirements` takes over when something does. */
function RequirementsSummary({ requirements }: { requirements: Requirements }) {
  const { checks, error } = requirements;
  if (error != null) {
    return (
      <p role="alert" className="text-sm text-text-secondary">
        Couldn't check this Mac. {error}
      </p>
    );
  }
  if (checks == null) {
    return (
      <p role="status" className="text-sm text-text-secondary">
        Checking what it needs on this Mac…
      </p>
    );
  }
  if (checks.length === 0 || checks.some((check) => check.state !== "ready")) return null;
  return (
    <p role="status" className="flex items-center gap-1.5 text-sm text-text-secondary">
      <Check aria-hidden="true" className="size-4 shrink-0 text-success" />
      This Mac has everything it needs.
    </p>
  );
}

/** What this Mac lacks, each with its fix. Nothing here blocks Continue. */
function MissingRequirements({ checks }: { checks: RequirementCheck[] | null }) {
  const missing = checks?.filter((check) => check.state !== "ready") ?? [];
  if (missing.length === 0) return null;
  return (
    <section aria-labelledby="requirements-title" className="space-y-3">
      <h2 id="requirements-title" className="text-sm font-semibold">
        What it needs on this Mac
      </h2>
      <ul
        aria-label="What Skill Studio needs"
        className="divide-y divide-border rounded-md border border-border"
      >
        {missing.map((check) => (
          <RequirementRow key={check.id} check={check} />
        ))}
      </ul>
    </section>
  );
}

function RequirementRow({ check }: { check: RequirementCheck }) {
  const ready = check.state === "ready" || check.state === "not_checked";
  const fixId = check.fix != null ? `${check.id}-fix` : undefined;
  return (
    <li aria-describedby={fixId} className="space-y-1 px-3.5 py-2">
      <div className="flex items-baseline gap-3">
        <span className="min-w-0 flex-1 truncate text-sm font-medium">
          {check.label}
          {check.version != null && (
            <span className="ml-1.5 font-normal text-muted-foreground tabular-nums">
              {check.version}
            </span>
          )}
        </span>
        <span className={`shrink-0 text-sm ${ready ? "text-muted-foreground" : "text-warning"}`}>
          {STATE_WORDS[check.state]}
        </span>
      </div>
      {check.fix != null && (
        <p id={fixId} className="text-sm text-text-secondary">
          For {lowerFirst(check.needed_for)}. {check.fix}
        </p>
      )}
    </li>
  );
}

function lowerFirst(text: string): string {
  return text.charAt(0).toLowerCase() + text.slice(1);
}

const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";

function subscribeReducedMotion(onChange: () => void) {
  const query = window.matchMedia(REDUCED_MOTION_QUERY);
  query.addEventListener("change", onChange);
  return () => query.removeEventListener("change", onChange);
}

function useReducedMotion() {
  return useSyncExternalStore(
    subscribeReducedMotion,
    () => window.matchMedia(REDUCED_MOTION_QUERY).matches,
    () => false,
  );
}

/** Brand panel. The window's traffic lights overlay its top-left corner,
 * so the whole panel doubles as a drag region; every child ignores pointer
 * events so the drag reaches it. */
function WelcomeArt() {
  const reduceMotion = useReducedMotion();
  return (
    <div
      aria-hidden="true"
      data-tauri-drag-region
      className="relative w-[38%] max-w-[480px] shrink-0 overflow-hidden bg-[#150b2e]"
    >
      <div className="pointer-events-none absolute inset-0">
        <Dithering
          width="100%"
          height="100%"
          colorBack="#150b2e"
          colorFront="#5a45c4"
          // oxlint-disable-next-line anti-slop/no-shape-in-symbol-names -- Paper Shaders' own prop name
          shape="warp"
          type="4x4"
          size={3}
          scale={0.8}
          speed={reduceMotion ? 0 : 0.35}
        />
      </div>
      <div className="pointer-events-none absolute inset-0 bg-[radial-gradient(ellipse_60%_38%_at_50%_50%,#150b2e_40%,#150b2e00_100%)]" />
      <div className="pointer-events-none relative flex h-full flex-col items-center justify-center gap-4 p-10 text-center select-none">
        <img
          src="/skill-studio-logo.png"
          alt=""
          width={112}
          height={112}
          draggable={false}
          className="size-28 drop-shadow-[0_12px_24px_rgb(0_0_0/0.5)]"
        />
        <div className="space-y-1.5">
          <p className="text-xl font-semibold tracking-tight text-white">Skill Studio</p>
          <p className="max-w-64 text-sm text-balance text-white/80">
            Install, update and fix skills across your agents
          </p>
        </div>
      </div>
    </div>
  );
}
