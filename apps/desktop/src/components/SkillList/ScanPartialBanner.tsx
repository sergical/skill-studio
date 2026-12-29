// ============================================================================
// ScanPartialBanner - Warns when the background scan could not read every
// location, so the skill list may be missing entries: its read budget ran
// out, or macOS keeps the app out of a folder. See
// `SkillSnapshot.scan_partial`/`scan_observations`/`blocked_folders`
// (skill_refresh.rs).
// ============================================================================

import { useState } from "react";
import { joinNames } from "@skill-studio/lib";
import type { SkillSnapshot } from "@skill-studio/lib";
import { Button } from "@skill-studio/ui";

interface ScanPartialBannerProps {
  snapshot: Pick<SkillSnapshot, "blocked_folders" | "scan_observations" | "unread_roots">;
}

export function ScanPartialBanner({ snapshot }: ScanPartialBannerProps) {
  // A folder blocked after the user dismissed the notice shows it again.
  const [dismissedFolders, setDismissedFolders] = useState<string>();
  const { blocked_folders: blocked, scan_observations: observations, unread_roots } = snapshot;
  const folders = joinNames(blocked);
  if (dismissedFolders === folders) return null;

  return (
    <div
      role="status"
      className="flex items-start justify-between gap-3 rounded-sm border border-warning bg-warning-soft px-3.5 py-2.5 text-sm text-text-primary"
    >
      <div className="flex-1">
        {blocked.length > 0 ? (
          <>
            <p className="font-medium select-text">
              macOS doesn’t let Skill Studio read {folders}, so skills in projects there can be
              missing.
            </p>
            <p className="mt-1 select-text">
              To allow it, open System Settings › Privacy & Security › Files & Folders and turn on{" "}
              {folders} for Skill Studio. Then click Sync.
            </p>
          </>
        ) : (
          <p className="select-text">
            Scan incomplete: {unread_roots.length} locations were not read. Showing the last
            complete result for those locations.
          </p>
        )}
        {observations.length > 0 && (
          <details className="mt-1 text-text-secondary">
            <summary className="select-none">Details</summary>
            <ul className="mt-1 list-disc pl-4 select-text">
              {observations.map((observation) => (
                <li key={observation}>{observation}</li>
              ))}
            </ul>
          </details>
        )}
      </div>
      <Button
        variant="ghost"
        size="icon-xs"
        onClick={() => setDismissedFolders(folders)}
        className="shrink-0 text-text-tertiary"
        aria-label="Dismiss"
      >
        ×
      </Button>
    </div>
  );
}
