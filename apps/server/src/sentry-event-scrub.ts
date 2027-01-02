// ============================================================================
// Skill Studio - Sentry Event Scrub
// The Worker's Sentry `beforeSend` and `beforeSendSpan` hooks: this proxy is public, so an event it
// sends must never leak who called it or what they asked for.
// ============================================================================

import { methodLabel, PROXY_ROUTE_TEMPLATES, proxyRouteFor } from "./skills-proxy-app";

import type { CloudflareOptions, ErrorEvent } from "@sentry/cloudflare";

/** Keep the route, known upstream failures and original stack frames. */
export function scrubSentryEvent<E extends ErrorEvent>(event: E): E {
  // Without a location, Sentry works out a city from the connection.
  event.user = { geo: {} };
  delete event.breadcrumbs;
  if (event.contexts) delete event.contexts.culture;
  if (event.request) {
    const method = methodLabel(event.request.method ?? "");
    const url = event.request.url;
    const path = url && URL.canParse(url) ? new URL(url).pathname : "";
    const route = proxyRouteFor(path);
    event.request = { method, url: route === "other" ? "other" : PROXY_ROUTE_TEMPLATES[route] };
  }
  // Fetch exceptions can quote arbitrary upstream URLs. Preserve their original frames.
  for (const value of event.exception?.values ?? []) {
    if (
      value.value &&
      !/^skills\.sh answered \d{3}( with (a redirect|a non-JSON body))?$/.test(value.value)
    ) {
      value.value = "Skills proxy request failed";
    }
  }
  if (event.contexts?.trace) delete event.contexts.trace.data;
  return event;
}

type StreamedSpan = Parameters<NonNullable<CloudflareOptions["beforeSendSpan"]>>[0];

const routeNames = new Set<string>([...Object.values(PROXY_ROUTE_TEMPLATES), "other"]);

/** The SDK instruments outgoing fetches too. Keep the templated inbound name
 * and the status, without copying URLs, baggage, or HTTP attributes. */
export function scrubSentrySpan(span: StreamedSpan): StreamedSpan {
  const [method, path] = span.name.split(" ");
  span.name =
    span.is_segment && routeNames.has(path) ? `${methodLabel(method)} ${path}` : "proxy.fetch";
  const attributes = span.attributes;
  span.attributes = {
    "sentry.op": span.is_segment ? "http.server" : "http.client",
    surface: "proxy",
  };
  for (const key of ["sentry.release", "sentry.environment", "http.response.status_code"]) {
    if (attributes[key] !== undefined) span.attributes[key] = attributes[key];
  }
  delete span.links;
  return span;
}
