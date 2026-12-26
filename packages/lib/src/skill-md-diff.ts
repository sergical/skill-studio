// ============================================================================
// Skill Studio - skill-md-diff
// The unified diff between two SKILL.md texts, for the compare and repair
// dialogs.
// ============================================================================

import { FILE_HEADERS_ONLY, formatPatch, structuredPatch } from "diff";

/** Lines of context kept around each change, matching a typical `git diff`. */
const CONTEXT_LINES = 3;

/** A single read-only unified diff between `oldText` and `newText`. */
export function unifiedSkillMdDiff(oldText: string, newText: string): string {
  const patch = structuredPatch("SKILL.md", "SKILL.md", oldText, newText, undefined, undefined, {
    context: CONTEXT_LINES,
  });
  return formatPatch(
    { ...patch, oldFileName: "a/SKILL.md", newFileName: "b/SKILL.md" },
    FILE_HEADERS_ONLY,
  );
}
