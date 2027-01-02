// ============================================================================
// failure-advice - Turns what a tool wrote when it failed into the one thing
// the person can do about it. Notices and Home's update check read it from
// here, so the same failure gives the same advice.
// ============================================================================

/** Tool output, as far as it names a cause the person can do something about, and what to do. */
const CAUSES: readonly (readonly [RegExp, string])[] = [
  [
    /rate limit/i,
    "GitHub allows only so many checks an hour. Try again later, or sign in with `gh auth login`.",
  ],
  [
    /gh auth login|not (logged|signed) in|HTTP 401|bad credentials/i,
    "GitHub needs you to sign in. Run `gh auth login` in a terminal, then try again.",
  ],
  [
    /organization sign-in|SAML|SSO/,
    "A GitHub organization asks you to sign in for one of its repositories. Run `gh auth refresh` in a terminal, then try again.",
  ],
  [
    /ENOTFOUND|EAI_AGAIN|ETIMEDOUT|ECONNREFUSED|ECONNRESET|could not resolve host|network is unreachable|internet connection/i,
    "Check your internet connection, then try again.",
  ],
  [/ENOSPC|no space left/i, "This Mac is out of disk space. Free some, then try again."],
];

/** What the person can do about the failure `text` describes; `null` when it names no cause we know. */
export function failureAdvice(text: string): string | null {
  return CAUSES.find(([cause]) => cause.test(text))?.[1] ?? null;
}
