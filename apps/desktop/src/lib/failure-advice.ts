// ============================================================================
// failure-advice - Turns what a tool wrote when it failed into the one thing
// the person can do about it, and tells a tool's words from our own.
// ============================================================================

/** Tool output, as far as it names a cause the person can do something about, and what to do. */
const CAUSES: readonly (readonly [RegExp, string])[] = [
  [
    /rate limit/i,
    "GitHub allows only so many checks an hour. Try again later, or run gh auth login in a terminal to sign in.",
  ],
  [
    /gh auth login|not (logged|signed) in|HTTP 401|bad credentials/i,
    "GitHub needs you to sign in. Run gh auth login in a terminal, then try again.",
  ],
  [
    /organization sign-in|SAML|SSO/,
    "A GitHub organization asks you to sign in for one of its repositories. Run gh auth refresh in a terminal, then try again.",
  ],
  [
    /ENOTFOUND|EAI_AGAIN|ETIMEDOUT|ECONNREFUSED|ECONNRESET|could not resolve host|network is unreachable|internet connection|timed out/i,
    "Check your internet connection, then try again.",
  ],
  [/ENOSPC|no space left/i, "This Mac is out of disk space. Free some, then try again."],
];

/** What the person can do about the failure `text` describes; `null` when it names no cause we know. */
export function failureAdvice(text: string): string | null {
  return CAUSES.find(([cause]) => cause.test(text))?.[1] ?? null;
}

/** A tool's own words, which say nothing to a person who did not run that tool: several lines, an
 * exit code, an error code, or "git ls-remote failed". */
const TOOL_WORDS = [
  /\n|\(os error \d+\)|\bE[A-Z]{5,}\b/,
  /^(error|fatal|warning):|exit(ed)?( with)? (code|status)|^`?(git|npm|npx|gh|claude|chezmoi)\b.*\bfailed\b/i,
];

export const isToolOutput = (text: string) => TOOL_WORDS.some((words) => words.test(text));
