// ============================================================================
// Skill Studio - Worker
// The Cloudflare Workers entry point for the skills.sh proxy: this URL is
// public (unlike the Node dev server, which only ever binds 127.0.0.1), so it
// wires the Workers Rate Limiting binding and the Cache API into
// `createSkillsProxyApp` before every request reaches skills.sh.
// ============================================================================

import * as Sentry from "@sentry/cloudflare";

import {
  createSkillsProxyApp,
  methodLabel,
  PROXY_ROUTE_TEMPLATES,
  proxyRouteFor,
  type RateLimiter,
  type ResponseCache,
} from "./skills-proxy-app";
import { scrubSentryEvent, scrubSentrySpan } from "./sentry-event-scrub";

import type { CloudflareOptions } from "@sentry/cloudflare";

/** The subset of Workers' `Fetcher.env` this proxy reads: the skills.sh key
 * (set once with `wrangler secret put SKILLS_SH_API_KEY`), the rate limit
 * bindings declared in `wrangler.jsonc`, and the optional Sentry DSN (`wrangler
 * secret put SENTRY_DSN`). */
export interface Env {
  SKILLS_SH_API_KEY: string;
  SKILL_STUDIO_PROXY_PAUSED?: string;
  RATE_LIMITER: RateLimiter;
  DETAIL_RATE_LIMITER: RateLimiter;
  SENTRY_DSN?: string;
  SENTRY_ENVIRONMENT?: string;
  CF_VERSION_METADATA?: { id: string };
}

/** The Workers fetch handler's third argument - its `waitUntil` schedules the
 * Cache API write past the response, so a cache write never adds to the
 * caller's latency. Named narrowly instead of pulling in
 * `@cloudflare/workers-types` for one method. */
interface ExecutionContext {
  waitUntil(promise: Promise<unknown>): void;
  passThroughOnException(): void;
}

// `caches.default` is a Workers-only global (the edge Cache API) with no
// Node equivalent, so it isn't part of this project's `lib: ["ES2020"]`
// tsconfig - declared narrowly here instead of pulling in the full
// `@cloudflare/workers-types` package just for one global.
declare const caches: { default: ResponseCache };

/** Each rate limit binding's numbers, as declared under `ratelimits` in
 * `wrangler.jsonc` - the binding cannot report them, and the answer's
 * `X-RateLimit-*` headers need them. A test keeps the two in step. */
export const RATE_LIMITS = {
  RATE_LIMITER: { limit: 60, periodSeconds: 60 },
  DETAIL_RATE_LIMITER: { limit: 30, periodSeconds: 60 },
} as const;

const PROXY_REQUEST_DURATION = "skill_studio.proxy.request.duration";
const PROXY_REQUEST_FAILED = "Skills proxy request failed";

/** The SDK names a streamed request span by its raw method only, so every
 * route would group as one `GET` and any invented method would open a new
 * group. The template keeps skill names out of the name. */
function nameRequestSpanByRoute(request: Request): void {
  const route = proxyRouteFor(new URL(request.url).pathname);
  const span = Sentry.getActiveSpan();
  if (!span) return;
  const path = route === "other" ? "other" : PROXY_ROUTE_TEMPLATES[route];
  Sentry.updateSpanName(Sentry.getRootSpan(span), `${methodLabel(request.method)} ${path}`);
}

/** A caller's `sentry-trace` and `baggage` would make the SDK continue their
 * trace and copy their baggage, such as a made-up transaction name, into the
 * envelope header, where `beforeSendSpan` cannot reach it. */
function withoutCallerTrace(request: Request): Request {
  if (!request.headers.has("sentry-trace") && !request.headers.has("baggage")) return request;
  const headers = new Headers(request.headers);
  headers.delete("sentry-trace");
  headers.delete("baggage");
  return new Request(request, { headers });
}

function workerProxyOptions(env: Env, ctx: ExecutionContext) {
  return {
    apiKey: env.SKILLS_SH_API_KEY,
    paused: env.SKILL_STUDIO_PROXY_PAUSED === "1",
    rateLimits: {
      listAndSearch: { limiter: env.RATE_LIMITER, ...RATE_LIMITS.RATE_LIMITER },
      detail: { limiter: env.DETAIL_RATE_LIMITER, ...RATE_LIMITS.DETAIL_RATE_LIMITER },
    },
    cache: caches.default,
    waitUntil: (promise: Promise<unknown>) => ctx.waitUntil(promise),
  };
}

const handler = {
  fetch(request: Request, env: Env, ctx: ExecutionContext): Response | Promise<Response> {
    nameRequestSpanByRoute(request);
    const options = workerProxyOptions(env, ctx);
    const app = createSkillsProxyApp({
      ...options,
      reportServerError: (error, { kind }) =>
        Sentry.captureException(error, { tags: { error_kind: kind } }),
      observeProxyRequest: ({ route, status, durationMs }) => {
        Sentry.metrics.distribution(PROXY_REQUEST_DURATION, durationMs, {
          unit: "millisecond",
          attributes: { route, status },
        });
        if (status >= 500 && !(options.paused && status === 503)) {
          Sentry.logger.error(PROXY_REQUEST_FAILED, { route, status, durationMs });
        }
      },
    });
    return app.fetch(request);
  },
};

/** Without `SENTRY_DSN` the SDK still initializes on every request but has no
 * transport, so it captures locally and sends nothing.
 *
 * Production samples one request in ten. Staging keeps all traces.
 * SDK v11 streams spans, so `beforeSendTransaction` never runs. `dataCollection`
 * keeps the search text, client IP, cookies, headers and bodies off spans and
 * events at the source. `beforeSendSpan` keeps only the route, release,
 * environment and status. `tracePropagationTargets: []` keeps `sentry-trace` and
 * `baggage` headers off the outgoing skills.sh requests. */
function sentryOptionsFor(env: Env): CloudflareOptions {
  return {
    dsn: env.SENTRY_DSN,
    environment: env.SENTRY_ENVIRONMENT || "production",
    release: env.CF_VERSION_METADATA?.id,
    initialScope: { tags: { surface: "proxy" } },
    tracesSampleRate: env.SENTRY_ENVIRONMENT === "staging" ? 1 : 0.1,
    dataCollection: {
      userInfo: false,
      cookies: false,
      httpHeaders: false,
      httpBodies: [],
      urlQueryParams: false,
    },
    beforeSend: scrubSentryEvent,
    beforeSendSpan: scrubSentrySpan,
    beforeSendLog: (log) => (log.message === PROXY_REQUEST_FAILED ? log : null),
    beforeSendMetric: (metric) => (metric.name === PROXY_REQUEST_DURATION ? metric : null),
    tracePropagationTargets: [],
  };
}

const sentryHandler = Sentry.withSentry(sentryOptionsFor, handler);

export default {
  fetch(request: Request, env: Env, ctx: ExecutionContext) {
    if (request.headers.get("dnt") === "1" || request.headers.get("sec-gpc") === "1") {
      return createSkillsProxyApp(workerProxyOptions(env, ctx)).fetch(request);
    }
    return sentryHandler.fetch(withoutCallerTrace(request), env, ctx);
  },
};
