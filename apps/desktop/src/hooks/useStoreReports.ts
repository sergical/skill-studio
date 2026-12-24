// ============================================================================
// useStoreReports - The listing and sessions reports the store caches. Each
// hook returns the cached report and asks the store to read it again when the
// component mounts and when what the report covers changes.
// ============================================================================

import { useEffect, useEffectEvent, useRef } from "react";
import type { ListingRequest, SkillHistory } from "@skill-studio/lib";
import { listingReportKey, sessionsReportKey, useAppStore } from "../store/appStore";

/** The listing request for a scope as the agents are set up now, with no "what if" budget. */
export function currentListingRequest(projectPath: string | null): ListingRequest {
  return {
    project_path: projectPath,
    claude_budget_fraction: null,
    claude_context_window_tokens: null,
    codex_max_context_tokens: null,
    claude_transcript: null,
    codex_transcript: null,
  };
}

/**
 * The cached listing report for the home (`null`) or one project. `contentHash` is what the
 * caller knows the report was computed from: a new value reads the report again. While
 * `enabled` is false nothing is read; once it is true again, a hash already read is not read
 * again. A report missing from the cache, as after a skill list setting is saved, is read again.
 */
export function useListingReport(projectPath: string | null, contentHash = "", enabled = true) {
  const report = useAppStore(
    (state) => state.listingReports[listingReportKey(currentListingRequest(projectPath))],
  );
  const missing = report === undefined;
  const lastRead = useRef<string | null>(null);

  useEffect(() => {
    if (!enabled) return;
    const read = JSON.stringify([projectPath, contentHash]);
    if (lastRead.current === read && !missing) return;
    lastRead.current = read;
    useAppStore.getState().refreshListing(currentListingRequest(projectPath));
  }, [projectPath, contentHash, enabled, missing]);

  return report;
}

/** The comparison reads every skill's text, so opening page after page shares one read. */
const USAGE_COMPARE_FRESH_MS = 5 * 60_000;

// A detail page may reopen inside the five-minute cache window. Compare the
// activity that prompted the read, never the desktop invocation count with
// the report's count of distinct sessions.
function activity(history: SkillHistory | undefined, name: string) {
  const stats = history?.invocations.find((s) => s.skill === name);
  return JSON.stringify([
    history?.history_status,
    history?.agents_with_history,
    stats?.by_harness_30_days,
    stats?.by_trigger_30_days,
  ]);
}

/** A review is an explicit request for current advice. Share it with any skill opened from it. */
export function requestUsageComparison() {
  useAppStore.getState().refreshUsageCompare();
}

/** The cached comparison of how agents use skills. A new `skillState` while the caller is on
 * screen, as after a switch, reads it again. */
export function useUsageCompare(
  skillState: string | null,
  history: SkillHistory | undefined,
  name?: string,
) {
  const report = useAppStore((state) => state.usageCompare);
  const review = name === undefined;
  const evidence = review ? skillState : activity(history, name);
  const previous = review ? report?.evidence?.reviewKey : activity(report?.evidence?.history, name);
  const stale = evidence !== previous;
  const lastState = useRef({ skillState, evidence });
  const request = useEffectEvent(() => {
    useAppStore.getState().refreshUsageCompare({
      history: history && {
        invocations: history.invocations,
        history_status: history.history_status,
        agents_with_history: history.agents_with_history,
      },
      reviewKey: review ? skillState : report?.evidence?.reviewKey,
    });
  });

  useEffect(() => {
    const changed =
      !review &&
      (lastState.current.skillState !== skillState || lastState.current.evidence !== evidence);
    lastState.current = { skillState, evidence };
    if (skillState === null) return;
    const { usageCompare } = useAppStore.getState();
    const fresh =
      usageCompare?.data && Date.now() - usageCompare.requestedAt < USAGE_COMPARE_FRESH_MS;
    if (!changed && !stale && (fresh || usageCompare?.refreshing)) return;
    request();
  }, [skillState, review, evidence, stale]);

  return skillState !== null && stale && report ? { ...report, refreshing: true } : report;
}

/** The cached report on the last `sessions` sessions of the home (`null`) or one project. */
export function useSessionsReport(projectPath: string | null, sessions: number, contentHash = "") {
  const report = useAppStore(
    (state) => state.sessionsReports[sessionsReportKey({ project_path: projectPath, sessions })],
  );
  const lastRead = useRef<string | null>(null);

  useEffect(() => {
    const read = JSON.stringify([projectPath, sessions, contentHash]);
    if (lastRead.current === read) return;
    lastRead.current = read;
    useAppStore.getState().refreshSkillSessions({ project_path: projectPath, sessions });
  }, [projectPath, sessions, contentHash]);

  return report;
}
