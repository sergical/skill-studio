// ============================================================================
// Skill Studio - useFirstRun
// Talks to skill-api.ts for the first-run harness screen (unit 3.2) so the
// component itself stays presentational - see the layering rule in
// .oxlintrc.json (components go through the store or a hook, not skill-api
// directly).
// ============================================================================

import { useEffect, useEffectEvent, useState } from "react";
import type {
  HarnessDetection,
  HarnessesChoice,
  HarnessReport,
  RequirementCheck,
} from "@skill-studio/lib";
import {
  checkRequirements,
  detectHarnesses,
  getHarnessesChoice,
  getSavedTelemetryChoice,
  saveHarnessesChoice,
} from "../lib/skill-api";
import { invokeErrorMessage } from "../lib/skill-command-error";

import { setHarnessDetection } from "./useDetectedHarnesses";

let launchDetection: Promise<HarnessReport> | undefined;
function detectAtLaunch(): Promise<HarnessReport> {
  launchDetection ??= detectHarnesses();
  return launchDetection;
}

interface FirstRunGateState {
  /** `null` while the saved-choice check is in flight. */
  showScreen: boolean | null;
}

type ChoiceRead = { ok: true; choice: HarnessesChoice | null } | { ok: false };

/** An unreadable registry (`ok: false`) skips the screen: the main app
 * already runs on a corrupt registry via `read_fork_registry_or_default`,
 * so a first-run screen whose Continue can never save would trap the user
 * instead of protecting them. */
export function showScreenForChoiceRead(read: ChoiceRead): boolean {
  return read.ok && read.choice === null;
}

/** Checks the registry for a saved choice once on mount. Calls `onSkip` when the check says the
 * screen is not needed, so the caller moves on without a second effect of its own. */
export function useFirstRunGate(onSkip: () => void): FirstRunGateState {
  const [showScreen, setShowScreen] = useState<boolean | null>(null);
  const settle = useEffectEvent((show: boolean) => {
    setShowScreen(show);
    if (!show) onSkip();
  });

  useEffect(() => {
    let cancelled = false;
    void loadLaunchChoice({
      readChoice: getHarnessesChoice,
      detect: detectAtLaunch,
      onChoice: (choice) => setHarnessDetection({ choice }),
      onGate: (show) => {
        if (!cancelled) settle(show);
      },
      onReport: (report) => setHarnessDetection({ report }),
      onError: (error) => setHarnessDetection({ error }),
    }).catch(() => {
      if (!cancelled) settle(false);
    });
    return () => {
      cancelled = true;
    };
  }, []);

  return { showScreen };
}

export async function loadLaunchChoice(effects: {
  readChoice: () => Promise<HarnessesChoice | null>;
  detect: () => Promise<HarnessReport>;
  onChoice: (choice: HarnessesChoice | null) => void;
  onGate: (show: boolean) => void;
  onReport: (report: HarnessReport) => void;
  onError: (message: string) => void;
}): Promise<void> {
  try {
    const choice = await effects.readChoice();
    effects.onChoice(choice);
    effects.onGate(showScreenForChoiceRead({ ok: true, choice }));
    if (choice === null) return;
  } catch (cause) {
    effects.onChoice(null);
    effects.onGate(showScreenForChoiceRead({ ok: false }));
    effects.onError(invokeErrorMessage(cause));
  }
  void effects
    .detect()
    .then(effects.onReport)
    .catch((cause: unknown) => effects.onError(invokeErrorMessage(cause)));
}

interface FirstRunScreenState {
  rows: HarnessDetection[] | null;
  kept: Set<string>;
  toggleRow: (id: string, checked: boolean) => void;
  searchProjectFolders: boolean;
  setSearchProjectFolders: (value: boolean) => void;
  telemetryEnabled: boolean;
  setTelemetryEnabled: (value: boolean) => void;
  /** Why harness detection failed; the screen still lets the user continue. */
  error: string | null;
  /** Why the last save failed, kept apart from `error` so a save cannot hide or replace the detection reason. */
  saveError: string | null;
  saving: boolean;
  /** False until the saved telemetry choice has been read. Continue waits. */
  telemetryReady: boolean;
  /** Retry a failed telemetry settings read without leaving the screen. */
  retryTelemetryRead: () => Promise<void>;
  continue: () => void;
}

/** The welcome screen's telemetry switch starts on; the registry itself
 * defaults to off (`skill_fork_registry.rs`) so a build that never shows
 * this screen never opts a user in. `save_harnesses_choice` writes
 * whatever the user leaves the switch at when they continue. */
const FIRST_RUN_TELEMETRY_DEFAULT = true;

interface FirstRunSave {
  choice: HarnessesChoice;
  telemetryEnabled: boolean;
}

/** Builds `saveHarnessesChoice`'s arguments from the screen's state, kept
 * apart from `continueToApp` so a test can check the save without a
 * `tauri::AppHandle`-backed `saveHarnessesChoice` call. */
export function buildFirstRunSave(
  kept: Set<string>,
  searchProjectFolders: boolean,
  telemetryEnabled: boolean,
  savedAt: string,
): FirstRunSave {
  return {
    choice: {
      kept: Array.from(kept),
      search_project_folders: searchProjectFolders,
      saved_at: savedAt,
    },
    telemetryEnabled,
  };
}

/** Continue waits for detection still in flight, the saved telemetry choice,
 * or a save in progress. Neither a detection error nor a save error blocks
 * it: the user continues with an empty or partial choice rather than being
 * trapped on a screen a failed probe or a failed write can never let
 * them leave. A failed telemetry read leaves Continue clickable so it can
 * retry without relaunching. */
export function continueIsBlocked(state: {
  rows: HarnessDetection[] | null;
  error: string | null;
  saving: boolean;
  telemetryReady: boolean;
  saveError?: string | null;
}): boolean {
  const detecting = state.rows == null && state.error == null;
  if (detecting || state.saving) return true;
  if (!state.telemetryReady && state.saveError == null) return true;
  return false;
}

/** Saves the welcome-screen choice and then opens the app. A save that fails keeps the
 *  welcome screen: `onSaved` is not called and `onSaveFailed` gets the reason text. */
export async function saveChoiceThenOpenApp(
  save: () => Promise<void>,
  effects: { onSaved: () => void; onSaveFailed: (reason: string) => void },
): Promise<void> {
  try {
    await save();
  } catch (cause) {
    effects.onSaveFailed(invokeErrorMessage(cause));
    return;
  }
  effects.onSaved();
}

/** Detects harnesses once on mount, tracks which rows the user keeps
 * (defaulting every non-"not_found" row to kept once detection resolves),
 * and exposes `continue` to persist the choice through
 * `saveHarnessesChoice`. */
export function useFirstRunScreen(onSaved: () => void): FirstRunScreenState {
  const [rows, setRows] = useState<HarnessDetection[] | null>(null);
  const [kept, setKept] = useState<Set<string>>(new Set());
  const [searchProjectFolders, setSearchProjectFolders] = useState(true);
  const [telemetryEnabled, setTelemetryEnabled] = useState(FIRST_RUN_TELEMETRY_DEFAULT);
  const [telemetryTouched, setTelemetryTouched] = useState(false);
  const [telemetryReady, setTelemetryReady] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  function loadTelemetryChoice(): Promise<void> {
    setSaveError(null);
    setTelemetryReady(false);
    return getSavedTelemetryChoice()
      .then((saved) => {
        if (saved !== null) setTelemetryEnabled(saved);
        setTelemetryReady(true);
      })
      .catch((cause: unknown) => {
        // Keep consent closed until a read succeeds. Continue stays clickable
        // so the user can retry without relaunching.
        setSaveError(`Couldn't read the telemetry setting. ${invokeErrorMessage(cause)}`);
      });
  }

  useEffect(() => {
    let cancelled = false;
    setSaveError(null);
    setTelemetryReady(false);
    void getSavedTelemetryChoice()
      .then((saved) => {
        if (cancelled) return;
        if (saved !== null) setTelemetryEnabled(saved);
        setTelemetryReady(true);
      })
      .catch((cause: unknown) => {
        if (cancelled) return;
        setSaveError(`Couldn't read the telemetry setting. ${invokeErrorMessage(cause)}`);
      });
    detectAtLaunch()
      .then((report) => {
        if (cancelled) return;
        setHarnessDetection({ report });
        setRows(report.harnesses);
        const found = new Set<string>();
        for (const row of report.harnesses) {
          if (row.state !== "not_found") found.add(row.id);
        }
        setKept(found);
      })
      .catch((cause: unknown) => {
        if (!cancelled) {
          const message = invokeErrorMessage(cause);
          setError(message);
          setHarnessDetection({ error: message });
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  function toggleRow(id: string, checked: boolean) {
    const next = new Set(kept);
    if (checked) next.add(id);
    else next.delete(id);
    setKept(next);
  }

  function setTelemetryEnabledByUser(value: boolean) {
    setTelemetryTouched(true);
    setTelemetryEnabled(value);
  }

  function continueToApp() {
    if (!telemetryReady) {
      // A failed initial read leaves Continue blocked; retry keeps consent
      // closed until the settings file can be read.
      void loadTelemetryChoice();
      return;
    }
    setSaveError(null);
    setSaving(true);
    const { choice, telemetryEnabled: savedTelemetryEnabled } = buildFirstRunSave(
      kept,
      searchProjectFolders,
      telemetryEnabled,
      new Date().toISOString(),
    );
    void saveChoiceThenOpenApp(
      () => saveHarnessesChoice(choice, savedTelemetryEnabled, telemetryTouched),
      {
        onSaved: () => {
          setHarnessDetection({ choice });
          onSaved();
        },
        onSaveFailed: (reason) => {
          setSaveError(`Couldn't save your choice. ${reason}`);
          setSaving(false);
        },
      },
    );
  }

  return {
    rows,
    kept,
    toggleRow,
    searchProjectFolders,
    setSearchProjectFolders,
    telemetryEnabled,
    setTelemetryEnabled: setTelemetryEnabledByUser,
    error,
    saveError,
    saving,
    telemetryReady,
    retryTelemetryRead: loadTelemetryChoice,
    continue: continueToApp,
  };
}

interface RequirementsState {
  /** `null` while the check runs. */
  checks: RequirementCheck[] | null;
  /** Why the check itself failed; the screen still lets the user continue. */
  error: string | null;
}

/** Checks once on mount what Skill Studio needs on this Mac. A missing
 * requirement never blocks Continue. */
export function useRequirements(): RequirementsState {
  const [state, setState] = useState<RequirementsState>({ checks: null, error: null });
  useEffect(() => {
    let cancelled = false;
    checkRequirements()
      .then((checks) => {
        if (!cancelled) setState({ checks, error: null });
      })
      .catch((cause: unknown) => {
        if (!cancelled) setState({ checks: null, error: invokeErrorMessage(cause) });
      });
    return () => {
      cancelled = true;
    };
  }, []);
  return state;
}
