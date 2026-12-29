// ============================================================================
// Skill Studio - Blocked Sources
// The skill sources known to spread malware, from `blocked-sources.json`. The
// proxy drops their skills from every search and listing answer.
// ============================================================================

import blockedSourceReports from "./blocked-sources.json" with { type: "json" };

/** A whole `owner/repo` or a whole domain, the two forms skills.sh uses. */
const SOURCE_FORMAT = /^(?:[a-z0-9-]+\/[a-z0-9._-]+|[a-z0-9-]+(?:\.[a-z0-9-]+)+)$/i;

/** Throws on an empty list or an entry that could never match, so that a bad
 * edit fails the tests and the deploy instead of letting a source through. */
function readBlockedSources(reports: readonly { sources: readonly string[] }[]): Set<string> {
  const sources = reports.flatMap((report) => report.sources);
  const malformed = sources.filter((source) => !SOURCE_FORMAT.test(source));
  if (sources.length === 0 || malformed.length > 0) {
    throw new Error(
      `blocked-sources.json must list owner/repo or domain sources; malformed: ${JSON.stringify(malformed)}`,
    );
  }
  return new Set(sources.map((source) => source.toLowerCase()));
}

/** Lowercase. Compare whole sources only: a similar name is a different source. */
export const BLOCKED_SOURCES: ReadonlySet<string> = readBlockedSources(blockedSourceReports);
