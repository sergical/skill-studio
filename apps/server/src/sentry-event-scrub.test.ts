// ============================================================================
// Skill Studio - Sentry Event Scrub tests
// Covers the Worker's Sentry `beforeSend` hook: it must never let a caller's
// IP, headers, cookies, query string, or user data leave the Worker.
// ============================================================================

import { describe, expect, it } from "vitest";

import { scrubSentryEvent } from "./sentry-event-scrub";

import type { ErrorEvent } from "@sentry/cloudflare";

describe("scrubSentryEvent", () => {
  it("a fetch breadcrumb carrying a query string is removed from the event", () => {
    // SAFETY: only `breadcrumbs` matters to this test.
    const event = {
      type: undefined,
      breadcrumbs: [
        { category: "fetch", data: { url: "https://skills.sh/api/v1/skills/search?q=secret" } },
      ],
    } as ErrorEvent;

    const scrubbed = scrubSentryEvent(event);

    expect(scrubbed.breadcrumbs).toBeUndefined();
  });
  it("a fetch exception keeps caller text out of its message", () => {
    // SAFETY: only `exception.values` matters to this test.
    const event = {
      type: undefined,
      exception: {
        values: [{ value: "fetch failed for https://skills.sh/api/v1/skills/search?q=secret" }],
      },
    } as ErrorEvent;

    const scrubbed = scrubSentryEvent(event);

    expect(scrubbed.exception?.values?.[0]?.value).toBe("Skills proxy request failed");
  });
  it("an event gives Sentry an empty location in place of the caller", () => {
    const scrubbed = scrubSentryEvent({ type: undefined, user: { ip_address: "203.0.113.7" } });

    expect(scrubbed.user).toEqual({ geo: {} });
  });
});
