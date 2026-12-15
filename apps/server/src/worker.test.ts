// ============================================================================
// Skill Studio - Worker tests
// Runs the deployed Worker export and records what its Sentry transport posts
// to the ingest URL, so a test reads exactly what would reach Sentry: request
// traces use fixed route names, and no caller detail (search text, IP, user agent,
// cookie, timezone, trace headers, body sizes, made-up methods) or the
// skills.sh key may be in them.
// ============================================================================

import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { experimental_readRawConfig } from "wrangler";

import worker, { RATE_LIMITS } from "./worker";

import type { Env } from "./worker";

const SEARCH_TEXT = "private-search-text";
const CALLER_IP = "203.0.113.7";
const CALLER_AGENT = "CallerAgent/9.9";
const CALLER_COOKIE = "session=caller-cookie";
const CALLER_TIMEZONE = "Pacific/Chatham";
const API_KEY = "skills-sh-test-key";
const CALLER_TRACE_ID = "c0ffee00c0ffee00c0ffee00c0ffee00";
const CALLER_METHOD = "PRIVATE123";
const WORKER_VERSION = "cf-version-0001";
const CALLER_DETAILS = [SEARCH_TEXT, CALLER_IP, CALLER_AGENT, CALLER_COOKIE, CALLER_TIMEZONE];

const sentToSentry: string[] = [];
const upstreamCalls: Request[] = [];
let upstreamStatus = 200;

async function fakeFetch(input: string | URL | Request, init?: RequestInit): Promise<Response> {
  const request = new Request(input, init);
  if (request.url.includes("ingest.sentry.io")) {
    sentToSentry.push(await request.text());
    return new Response(null, { status: 200 });
  }
  upstreamCalls.push(request);
  const body = JSON.stringify({ skills: [] });
  return new Response(body, {
    status: upstreamStatus,
    headers: {
      "content-type": "application/json",
      "content-length": String(body.length),
      "Retry-After": "120",
    },
  });
}

/** The fields these tests read from a span item and an event item. */
interface SentItem {
  items?: { is_segment: boolean; attributes: { "sentry.release"?: { value: string } } }[];
  release?: string;
}

/** The payloads of every envelope item of `type`. An envelope is a header line,
 * then a header line and a payload line per item. */
function envelopeItems(envelopes: string[], type: string): SentItem[] {
  return envelopes.flatMap((envelope) => {
    const lines = envelope.split("\n").filter(Boolean);
    const items: SentItem[] = [];
    for (let i = 1; i + 1 < lines.length; i += 2) {
      if (JSON.parse(lines[i]).type === type) items.push(JSON.parse(lines[i + 1]));
    }
    return items;
  });
}

interface CallOptions {
  method?: string;
  path?: string;
  headers?: Record<string, string>;
  env?: Partial<Env>;
}

async function callWorker({
  method = "GET",
  path = `/api/v1/skills/search?q=${SEARCH_TEXT}`,
  headers = {},
  env: overrides,
}: CallOptions = {}) {
  const request = new Request(`https://api.example.test${path}`, {
    method,
    headers: {
      "cf-connecting-ip": CALLER_IP,
      "x-forwarded-for": CALLER_IP,
      "user-agent": CALLER_AGENT,
      cookie: CALLER_COOKIE,
      ...headers,
    },
  });
  Object.defineProperty(request, "cf", {
    value: { timezone: CALLER_TIMEZONE, httpProtocol: "HTTP/2" },
  });
  const pending: Promise<unknown>[] = [];
  const env: Env = {
    SKILLS_SH_API_KEY: API_KEY,
    SENTRY_ENVIRONMENT: "staging",
    RATE_LIMITER: { limit: async () => ({ success: true }) },
    DETAIL_RATE_LIMITER: { limit: async () => ({ success: true }) },
    SENTRY_DSN: "https://examplePublicKey@o0.ingest.sentry.io/0",
    CF_VERSION_METADATA: { id: WORKER_VERSION },
    ...overrides,
  };
  const ctx = {
    waitUntil: (promise: Promise<unknown>) => pending.push(promise),
    passThroughOnException: () => {},
  };

  const response = await worker.fetch(request, env, ctx);
  for (let settled = 0; settled < pending.length; settled = pending.length) {
    await Promise.all(pending);
  }
  return { response, payload: sentToSentry.join("\n"), envelopes: [...sentToSentry] };
}

beforeAll(() => {
  vi.stubGlobal("fetch", fakeFetch);
  vi.stubGlobal("caches", {
    default: { match: async () => undefined, put: async () => {} },
  });
});

beforeEach(() => {
  sentToSentry.length = 0;
  upstreamCalls.length = 0;
  upstreamStatus = 200;
});

afterAll(() => {
  vi.unstubAllGlobals();
});

it("pauses catalog requests until the operator resumes the proxy", async () => {
  const env = { SKILL_STUDIO_PROXY_PAUSED: "1" };
  const paused = await callWorker({ env });
  expect(paused.response.status).toBe(503);
  expect(paused.payload).not.toContain("Skills proxy request failed");
  expect(await paused.response.json()).toEqual({ error: "Skill browsing is temporarily paused" });
  const optedOut = await callWorker({ env, headers: { dnt: "1" } });
  expect(optedOut.response.status).toBe(503);
  const health = await callWorker({ env, path: "/health" });
  expect(health.response.status).toBe(200);
  expect(upstreamCalls).toHaveLength(0);

  const resumed = await callWorker();
  expect(resumed.response.status).toBe(200);
  expect(upstreamCalls).toHaveLength(1);
});

describe("Worker tracing", () => {
  it("sends the request trace using its route template", async () => {
    const { payload, envelopes } = await callWorker();

    expect(payload).toContain("skill_studio.proxy.request.duration");
    expect(payload).toContain('"type":"span"');
    expect(payload).toContain("GET /api/v1/skills/search");
    const spans = envelopeItems(envelopes, "span").flatMap((item) => item.items ?? []);
    const requestSpan = spans.find((span) => span.is_segment);
    expect(requestSpan?.attributes["sentry.release"]).toMatchObject({ value: WORKER_VERSION });
    for (const detail of [...CALLER_DETAILS, API_KEY]) expect(payload).not.toContain(detail);
  });

  it.each([401, 429])("reports the upstream %i without sending the server key", async (status) => {
    upstreamStatus = status;
    const { payload, response } = await callWorker();

    expect(response.status).toBe(status);
    expect(response.headers.get("Retry-After")).toBe(status === 401 ? null : "120");
    expect(payload).toContain(`skills.sh answered ${status}`);
    expect(payload).not.toContain(API_KEY);
  });

  it("keeps a local quota refusal out of upstream error reports", async () => {
    const { response, payload } = await callWorker({
      env: { RATE_LIMITER: { limit: async () => ({ success: false }) } },
    });
    expect(response.status).toBe(429);
    expect(upstreamCalls).toHaveLength(0);
    expect(payload).not.toContain('"type":"event"');
  });

  it("reports an invalid rate limiter and stops before calling skills.sh", async () => {
    const { response, payload } = await callWorker({
      // Simulate quota settings supplied in place of the Worker binding.
      env: { RATE_LIMITER: { limit: 60 } as unknown as Env["RATE_LIMITER"] },
    });
    expect(response.status).toBe(503);
    expect(await response.json()).toEqual({ error: "Skill browsing is temporarily unavailable" });
    expect(upstreamCalls).toHaveLength(0);
    expect(payload).toContain('"type":"event"');
    expect(payload).toContain('"error_kind":"unhandled"');
    expect(payload).not.toContain(API_KEY);
  });

  it("keeps the caller's details and the skills.sh key out of the error a 5xx upstream reports", async () => {
    upstreamStatus = 503;
    const { payload, response, envelopes } = await callWorker();
    expect(response.headers.get("Retry-After")).toBe("120");

    expect(payload).toContain("skills.sh answered 503");
    expect(payload).toContain('"environment":"staging"');
    expect(envelopeItems(envelopes, "event")[0]?.release).toBe(WORKER_VERSION);
    expect(payload).toContain("Skills proxy request failed");
    expect(payload).toMatch(/"type":"log"/);
    for (const detail of [...CALLER_DETAILS, API_KEY]) {
      expect(payload).not.toContain(detail);
    }
  });

  it("does not accept caller sampling or baggage", async () => {
    const { payload } = await callWorker({
      headers: {
        "sentry-trace": `${CALLER_TRACE_ID}-c0ffee00c0ffee00-1`,
        baggage: `sentry-trace_id=${CALLER_TRACE_ID},sentry-public_key=examplePublicKey,sentry-sample_rate=1,sentry-sampled=true,sentry-transaction=${SEARCH_TEXT}`,
      },
    });

    expect(payload).toContain('"type":"span"');
    expect(payload).not.toContain(CALLER_TRACE_ID);
    expect(payload).not.toContain(SEARCH_TEXT);
  });

  it("hides a made-up method in request spans", async () => {
    const { payload } = await callWorker({ method: CALLER_METHOD, path: "/api/v1/skills" });

    expect(payload).toContain('"type":"span"');
    expect(payload).not.toContain(CALLER_METHOD);
  });

  it("sends no Sentry envelope when the app opted out", async () => {
    upstreamStatus = 503;
    expect((await callWorker({ headers: { dnt: "1" } })).payload).toBe("");
  });

  it("adds no sentry-trace or baggage header to the skills.sh request", async () => {
    await callWorker();

    expect(upstreamCalls).toHaveLength(1);
    expect(upstreamCalls[0].headers.has("sentry-trace")).toBe(false);
    expect(upstreamCalls[0].headers.has("baggage")).toBe(false);
  });
});

/** One entry under `ratelimits` in `wrangler.jsonc`. */
interface DeclaredRateLimit {
  name: string;
  simple: { limit: number; period: number };
}

describe("rate limit numbers", () => {
  // Flow: someone changes a limit in wrangler.jsonc and deploys.
  // Expectation: the X-RateLimit-* headers still report the limits the
  // bindings enforce, since the bindings cannot say what they are.
  // Failure: clients pace themselves on a limit the Worker no longer has.
  it("match the ratelimits bindings declared in wrangler.jsonc", () => {
    const { rawConfig } = experimental_readRawConfig({
      config: new URL("../wrangler.jsonc", import.meta.url).pathname,
    });

    const declared = Object.fromEntries(
      rawConfig.ratelimits?.map(({ name, simple }: DeclaredRateLimit) => [
        name,
        { limit: simple.limit, periodSeconds: simple.period },
      ]) ?? [],
    );

    expect(declared).toEqual(RATE_LIMITS);
  });
});
