// ============================================================================
// Skill Studio - Skills Proxy App
// The runtime-neutral Hono app: proxies skills.sh's authenticated /api/v1
// surface so the desktop app never needs its own key (skills.sh keys aren't
// per-account). `src/server.ts` (Node, `@hono/node-server`) and
// `src/worker.ts` (Cloudflare Workers) both build this app and differ only in
// how they start listening and which `rateLimits`/`cache` they inject - the
// Worker's is public, so it rate-limits and edge-caches; the Node dev server
// passes neither and keeps today's unrestricted local behaviour.
// ============================================================================

import { Hono } from "hono";
import { HTTPException } from "hono/http-exception";

import { BLOCKED_SOURCES } from "./blocked-sources";

const UPSTREAM_BASE = "https://skills.sh/api/v1";

const UPSTREAM_TIMEOUT_MS = 8000;

/** The most bytes of one skills.sh answer the proxy reads. The largest
 * detail answer measured on 2026-12-01 was 1.29 MB (`anthropics/skills/pptx`,
 * every file's contents inline), so 8 MiB leaves room for 6x that. */
const MAX_UPSTREAM_BODY_BYTES = 8 * 1024 * 1024;

/** Any value `JSON.parse` can return. */
type JsonValue = string | number | boolean | null | JsonValue[] | JsonObject;

interface JsonObject {
  [key: string]: JsonValue;
}

function isJsonObject(value: JsonValue): value is JsonObject {
  return value !== null && !Array.isArray(value) && value instanceof Object;
}

/** `text` as JSON, or `undefined` when it is not JSON. */
function parseJson(text: string): JsonValue | undefined {
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

/** One proxied GET's outcome: the upstream's own status and JSON body when
 * it responded at all (any status, not just 2xx), or a synthetic `{ error }`
 * body when the request to skills.sh itself couldn't be made. */
interface ProxyResult {
  headers?: Record<string, string>;
  status: number;
  body: JsonValue | ReadableStream<Uint8Array>;
}

/** The exact skills.sh URL for `path` (e.g. `"/skills/search"`) and a
 * verbatim `search` string (e.g. `"?q=foo&limit=10"`, or `""`) - exported so
 * tests can check the URL a stubbed `fetch` was called with. */
function upstreamUrl(path: string, search: string): string {
  return `${UPSTREAM_BASE}${path}${search}`;
}

/** Reads `response`'s body as text, stopping as soon as it passes
 * `maxBytes` - `null` then, so a huge or endless answer never sits in memory
 * whole. A declared `Content-Length` over the limit is refused unread. */
async function readTextUpTo(response: Response, maxBytes: number): Promise<string | null> {
  if (Number(response.headers.get("content-length")) > maxBytes) {
    await response.body?.cancel();
    return null;
  }
  if (!response.body) return "";
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  const parts: string[] = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    total += value.byteLength;
    if (total > maxBytes) {
      await reader.cancel();
      return null;
    }
    parts.push(decoder.decode(value, { stream: true }));
  }
  parts.push(decoder.decode());
  return parts.join("");
}

/** Send quota headers immediately, even when the upstream has only sent its headers. */
function retryResponseBody(
  response: Response,
  maxBytes: number,
  request: AbortController,
  finish: () => void,
): ReadableStream<Uint8Array> {
  const encoder = new TextEncoder();
  let cancelled = false;
  return new ReadableStream({
    async start(stream) {
      // The first byte flushes headers on HTTP transports that coalesce the first write.
      stream.enqueue(encoder.encode(" "));
      try {
        const text = await readTextUpTo(response, maxBytes).catch(() => null);
        if (cancelled) return;
        const body = text === null ? undefined : parseJson(text);
        stream.enqueue(
          encoder.encode(
            JSON.stringify(body === undefined ? { error: "skills.sh request failed" } : body),
          ),
        );
        stream.close();
      } finally {
        finish();
      }
    },
    cancel() {
      cancelled = true;
      request.abort();
      finish();
    },
  });
}

function proxyResponse({ status, body, headers }: ProxyResult): Response {
  return body instanceof ReadableStream
    ? new Response(body, { status, headers: { ...headers, "Content-Type": "application/json" } })
    : Response.json(body, { status, headers });
}

/** Proxies one GET request to skills.sh with `apiKey` as a bearer token,
 * relaying the upstream's status and JSON body verbatim - a non-2xx upstream
 * response is still relayed as-is. A failure to reach skills.sh at all (network
 * error, DNS, etc.) maps to a `{ error }` body, and the call is bounded by
 * [`UPSTREAM_TIMEOUT_MS`] so a stalled connection cannot hold the request open -
 * the timeout abort is such a failure. A body over `maxBodyBytes` is a 502. */
export async function proxyGet(
  apiKey: string,
  path: string,
  search: string,
  fetchImpl: typeof fetch = fetch,
  reportServerError?: (cause: unknown, context: { kind: "upstream" | "unhandled" }) => void,
  timeoutMs = UPSTREAM_TIMEOUT_MS,
  maxBodyBytes = MAX_UPSTREAM_BODY_BYTES,
): Promise<ProxyResult> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  let streamingRetry = false;
  try {
    const response = await fetchImpl(upstreamUrl(path, search), {
      headers: { Authorization: `Bearer ${apiKey}` },
      signal: controller.signal,
      redirect: "manual",
    });
    if (response.type === "opaqueredirect" || (response.status >= 300 && response.status < 400)) {
      reportServerError?.(new Error(`skills.sh answered ${response.status} with a redirect`), {
        kind: "upstream",
      });
      return { status: 502, body: { error: "skills.sh redirected the request" } };
    }
    const retryAfter = response.headers.get("Retry-After");
    if (response.status === 429 || (response.status === 503 && retryAfter !== null)) {
      reportServerError?.(new Error(`skills.sh answered ${response.status}`), { kind: "upstream" });
      streamingRetry = true;
      return {
        status: response.status,
        headers: retryAfter ? { "Retry-After": retryAfter } : undefined,
        body: retryResponseBody(response, maxBodyBytes, controller, () => clearTimeout(timer)),
      };
    }
    // A download that breaks part way is a 502 below, never a cacheable 200.
    const text = await readTextUpTo(response, maxBodyBytes);
    if (text === null) {
      reportServerError?.(
        new Error(`skills.sh answered ${response.status} with a body over ${maxBodyBytes} bytes`),
        { kind: "upstream" },
      );
      return {
        status: 502,
        body: { error: `skills.sh answer is larger than the ${maxBodyBytes}-byte limit` },
      };
    }
    // The server owns the upstream credential and quota. Client requests that
    // our own limiter refuses do not reach this upstream response path.
    const upstreamFailure =
      response.status === 401 || response.status === 429 || response.status >= 500;
    let body = parseJson(text);
    if (body === undefined) {
      if (!upstreamFailure) {
        reportServerError?.(
          new Error(`skills.sh answered ${response.status} with a non-JSON body`),
          { kind: "upstream" },
        );
      }
      body = { error: "skills.sh returned a non-JSON response" };
    }
    if (upstreamFailure) {
      reportServerError?.(new Error(`skills.sh answered ${response.status}`), { kind: "upstream" });
    }
    return { status: response.status, body };
  } catch (error) {
    reportServerError?.(error, { kind: "upstream" });
    return {
      status: 502,
      body: {
        error: controller.signal.aborted
          ? "skills.sh request timed out"
          : "Failed to reach skills.sh",
      },
    };
  } finally {
    if (!streamingRetry) clearTimeout(timer);
  }
}

/** Drops the skills of blocked sources from a list or search answer. */
function withoutBlockedSources(result: ProxyResult): ProxyResult {
  const { status, body } = result;
  if (status !== 200 || body instanceof ReadableStream) return result;
  if (!isJsonObject(body) || !Array.isArray(body.data)) return result;
  const data = body.data.filter((skill) => {
    if (!isJsonObject(skill)) return true;
    // SAFETY: skills.sh gives every listed skill's source as text. Without it
    // this throws, so a changed answer is a reported 500 and never unfiltered.
    const source = skill.source as string;
    return !BLOCKED_SOURCES.has(source.toLowerCase());
  });
  return { ...result, body: { ...body, data } };
}

const LOGGED_METHODS = new Set(["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]);

export function methodLabel(method: string): string {
  return LOGGED_METHODS.has(method) ? method : "OTHER";
}

/** True only when no decoding layer turns a path segment into traversal or a separator. */
function decodesToSafePathSegment(segment: string): boolean {
  let decodedLayer = segment;
  while (true) {
    if (
      decodedLayer.length === 0 ||
      decodedLayer === "." ||
      decodedLayer === ".." ||
      decodedLayer.includes("/") ||
      decodedLayer.includes("\\")
    ) {
      return false;
    }
    const nextLayer = decodedLayer.replace(/%([0-9a-f]{2})/gi, (_escape, hex: string) =>
      String.fromCharCode(Number.parseInt(hex, 16)),
    );
    if (nextLayer === decodedLayer) return true;
    decodedLayer = nextLayer;
  }
}

/** True only when a raw path segment has valid percent encoding and stays safe when decoded. */
function isSafeRawPathSegment(segment: string): boolean {
  try {
    decodeURIComponent(segment);
  } catch {
    return false;
  }
  return decodesToSafePathSegment(segment);
}

/** Validates the unnormalized Node request target before Hono can route a normalized URL. */
export function isAllowedRawRequestTarget(rawTarget: string | undefined): boolean {
  if (!rawTarget) return false;

  const queryStart = rawTarget.indexOf("?");
  const rawPath = queryStart === -1 ? rawTarget : rawTarget.slice(0, queryStart);
  const rawQuery = queryStart === -1 ? "" : rawTarget.slice(queryStart + 1);
  try {
    decodeURIComponent(rawQuery);
  } catch {
    return false;
  }
  const segments = rawPath.split("/");
  if (segments[0] !== "" || segments.slice(1).some((segment) => !isSafeRawPathSegment(segment))) {
    return false;
  }

  const isApiV1 = segments[1] === "api" && segments[2] === "v1";
  if (!isApiV1) return true;

  const isSkillsRoute = segments[3] === "skills";
  const isListRoute = isSkillsRoute && segments.length === 4;
  const isSearchRoute = isSkillsRoute && segments.length === 5 && segments[4] === "search";
  const isDetailRoute = isSkillsRoute && isDetailId(segments.slice(4));
  return isListRoute || isSearchRoute || isDetailRoute;
}

/** skills.sh serves GitHub sources as owner/repo and well-known sources as a domain. */
function isDetailId(segments: string[]): boolean {
  return (
    segments.every(Boolean) &&
    (segments.length === 3 ||
      (segments.length === 2 && /^[a-z0-9-]+(?:\.[a-z0-9-]+)+$/i.test(segments[0])))
  );
}

/** Detects malformed first-pass percent encoding before Hono's tolerant parameter decoding hides it. */
function hasMalformedSkillDetailEncoding(url: string): boolean {
  const encodedSegments = new URL(url).pathname.split("/").slice(4);
  if (!isDetailId(encodedSegments)) return true;
  return encodedSegments.some((segment) => {
    try {
      decodeURIComponent(segment);
      return false;
    } catch {
      return true;
    }
  });
}

/** A per-caller rate limiter, matching the shape of a Workers Rate Limiting
 * binding (`env.RATE_LIMITER`) closely enough that tests can fake it without
 * Miniflare. */
export interface RateLimiter {
  limit(options: { key: string }): Promise<{ success: boolean }>;
}

/** One rate limit: the Workers binding that counts, and the numbers it was
 * declared with in `wrangler.jsonc`. The binding answers only pass or fail,
 * so the numbers are what `X-RateLimit-Limit` and `X-RateLimit-Reset` report. */
export interface RateLimitRule {
  limiter: RateLimiter;
  limit: number;
  periodSeconds: number;
}

/** The skill detail route answers with every file's contents, so it has its
 * own, tighter limit; list and search share the other. */
export interface RateLimitRules {
  listAndSearch: RateLimitRule;
  detail: RateLimitRule;
}

/** A response cache, matching the shape of the Workers Cache API
 * (`caches.default`) closely enough that tests can fake it in-memory. */
export interface ResponseCache {
  match(request: Request): Promise<Response | undefined>;
  put(request: Request, response: Response): Promise<void>;
}

interface CreateSkillsProxyAppOptions {
  apiKey: string;
  paused?: boolean;
  /** Defaults to the global `fetch` - overridable so tests never hit the network. */
  fetch?: typeof fetch;
  /** Only set on the public Worker entry; the Node dev server leaves this unset. */
  rateLimits?: RateLimitRules;
  /** Only set on the public Worker entry; the Node dev server leaves this unset. */
  cache?: ResponseCache;
  /** Schedules work past the response, e.g. Workers' `ExecutionContext.waitUntil` -
   * when absent, the cache write is awaited inline instead. */
  waitUntil?: (promise: Promise<unknown>) => void;
  /** Receives a skills.sh network failure, an upstream 401, 429, 5xx or non-JSON answer (`kind: "upstream"`),
   *  or a route that threw (`kind: "unhandled"`). Absent in the Node dev server; the Worker forwards it to Sentry. */
  reportServerError?: (cause: unknown, context: { kind: "upstream" | "unhandled" }) => void;
  observeProxyRequest?: (request: ProxyRequestTiming) => void;
}

export const PROXY_ROUTE_TEMPLATES = {
  health: "/health",
  list: "/api/v1/skills",
  search: "/api/v1/skills/search",
  detail: "/api/v1/skills/:owner/:repo/:slug",
} as const;

type ProxyRoute = keyof typeof PROXY_ROUTE_TEMPLATES | "other";

/** Request timing and outcome with bounded labels and no caller data. */
interface ProxyRequestTiming {
  route: ProxyRoute;
  status: number;
  durationMs: number;
}

export function proxyRouteFor(path: string): ProxyRoute {
  if (path === PROXY_ROUTE_TEMPLATES.health) return "health";
  if (path === PROXY_ROUTE_TEMPLATES.list) return "list";
  if (path === PROXY_ROUTE_TEMPLATES.search) return "search";
  if (
    path.startsWith("/api/v1/skills/") &&
    isDetailId(path.slice("/api/v1/skills/".length).split("/"))
  )
    return "detail";
  return "other";
}

/** Edge-cache lifetime per route family, in seconds - list/search results
 * churn faster than a single skill's detail page. */
function cacheTtlSecondsFor(path: string): number {
  return path === "/api/v1/skills" || path === "/api/v1/skills/search" ? 300 : 3600;
}

/** The only query params each route forwards upstream and keys the cache on,
 * sorted for a stable order - anything else (an unrelated param, or the same
 * params in a different order) is dropped so it can't fragment the cache or
 * drain a caller's rate-limit quota with cache-busting variations. The skill
 * detail route takes no query params at all. */
const ALLOWED_QUERY_PARAMS = {
  "/api/v1/skills": ["page", "per_page", "view"],
  "/api/v1/skills/search": ["limit", "q"],
} satisfies Record<string, readonly string[]>;

function hasAllowedQueryParams(path: string): path is keyof typeof ALLOWED_QUERY_PARAMS {
  return Object.prototype.hasOwnProperty.call(ALLOWED_QUERY_PARAMS, path);
}

/** The whole-number params and the values the proxy accepts. A value outside
 * the range, or not written as plain digits, is refused with a 400 that names
 * the range - never clamped, so a caller is not handed a page it did not ask
 * for. The desktop sends `limit=50`, `per_page=50` and pages from 0. skills.sh
 * itself takes `per_page` up to 500 and cuts `limit` to 200 without saying so. */
const INTEGER_QUERY_RANGES = {
  page: { min: 0, max: 10_000 },
  per_page: { min: 1, max: 100 },
  limit: { min: 1, max: 100 },
} satisfies Record<string, { min: number; max: number }>;

function isIntegerQueryParam(key: string): key is keyof typeof INTEGER_QUERY_RANGES {
  return Object.prototype.hasOwnProperty.call(INTEGER_QUERY_RANGES, key);
}

/** The first problem with `url`'s query for `path`, as the 400 body's text,
 * or `null` when every checked param is valid. Only the first value of each
 * param is checked, since only that one is forwarded. */
function queryProblem(path: string, url: string): string | null {
  const params = new URL(url).searchParams;
  const allowed: readonly string[] = hasAllowedQueryParams(path) ? ALLOWED_QUERY_PARAMS[path] : [];
  for (const key of allowed) {
    const value = params.get(key);
    if (!isIntegerQueryParam(key) || value === null) continue;
    const range = INTEGER_QUERY_RANGES[key];
    const number = /^[0-9]{1,6}$/.test(value) ? Number(value) : Number.NaN;
    if (!(number >= range.min && number <= range.max)) {
      return `${key} must be a whole number from ${range.min} to ${range.max}`;
    }
  }
  if (proxyRouteFor(path) === "detail") {
    const contents = params.get("contents");
    if (contents !== null && contents !== "true" && contents !== "false") {
      return "contents must be true or false";
    }
  }
  return null;
}

/** Rebuilds `url`'s query string using only `path`'s allowed params, in
 * sorted order and whole numbers written plainly - used for both the upstream
 * request and the cache key so the two always agree. */
function normalizedSearch(path: string, url: string): string {
  const allowed = hasAllowedQueryParams(path) ? ALLOWED_QUERY_PARAMS[path] : [];
  const params = new URL(url).searchParams;
  const kept = new URLSearchParams();
  for (const key of allowed) {
    const value = params.get(key);
    if (value === null) continue;
    // `page=007` and `page=7` are one page: one cache entry, one upstream call.
    kept.set(key, isIntegerQueryParam(key) ? String(Number(value)) : value);
  }
  const search = kept.toString();
  return search ? `?${search}` : "";
}

const RATE_LIMIT_HEADERS = ["X-RateLimit-Limit", "X-RateLimit-Remaining", "X-RateLimit-Reset"];

/** Builds the Hono app for `apiKey` - split out from each runtime's entry so
 * tests can exercise routes without starting a real listener, and so the
 * Node and Worker entries share one implementation. */
export function createSkillsProxyApp({
  apiKey,
  paused = false,
  fetch: fetchImpl = fetch,
  rateLimits,
  cache,
  waitUntil,
  reportServerError,
  observeProxyRequest,
}: CreateSkillsProxyAppOptions): Hono {
  const app = new Hono();

  // An `HTTPException` is Hono's own control-flow, not a bug, so it's never reported.
  app.onError((error, c) => {
    if (error instanceof HTTPException) {
      const res = error.getResponse();
      return c.newResponse(res.body, res);
    }
    // `no-console` bans `console.error` repo-wide, so this reaches the terminal and
    // Workers Logs the same way the request-logging middleware below does.
    process.stderr.write(
      `${error instanceof Error ? (error.stack ?? error.message) : String(error)}\n`,
    );
    reportServerError?.(error, { kind: "unhandled" });
    return c.json({ error: "Skill Studio server error" }, 500);
  });

  app.use("*", async (c, next) => {
    const start = Date.now();
    await next();
    const ms = Date.now() - start;
    const route = proxyRouteFor(c.req.path);
    observeProxyRequest?.({ route, status: c.res.status, durationMs: ms });
    process.stdout.write(
      `${JSON.stringify({ event: "proxy_request", method: methodLabel(c.req.method), route, status: c.res.status, duration_ms: ms })}\n`,
    );
  });

  app.use("*", async (c, next) => {
    const url = new URL(c.req.url);
    if (!isAllowedRawRequestTarget(`${url.pathname}${url.search}`)) {
      return c.json({ error: "Invalid request path" }, 400);
    }
    return next();
  });

  app.get("/health", (c) => c.json({ ok: true }));

  // The rate limiter and cache both key on GET-only semantics (an idempotent,
  // side-effect-free request whose URL fully determines the response), so a
  // non-GET method is rejected here, before either middleware runs, rather
  // than falling through to them and to Hono's routing.
  app.use("/api/v1/*", async (c, next) => {
    if (c.req.method !== "GET") {
      return c.json({ error: "Method not allowed" }, 405);
    }
    if (paused) {
      return c.json({ error: "Skill browsing is temporarily paused" }, 503, {
        "Cache-Control": "no-store",
      });
    }
    return next();
  });

  // A bad value is refused before the cache and the limiter, so it costs no
  // quota and never reaches skills.sh.
  app.use("/api/v1/*", async (c, next) => {
    const problem = queryProblem(c.req.path, c.req.url);
    if (problem) return c.json({ error: problem }, 400);
    return next();
  });

  // `?contents=false` on the detail route drops each file's `contents` and
  // keeps its `path`. It runs outside the cache, which keeps one full copy
  // per skill: a light request after a full one (or before) is a cache hit.
  app.use("/api/v1/*", async (c, next) => {
    await next();
    if (proxyRouteFor(c.req.path) !== "detail" || c.req.query("contents") !== "false") return;
    if (c.res.status !== 200) return;
    const body = parseJson(await c.res.clone().text());
    if (body === undefined || !isJsonObject(body) || !Array.isArray(body.files)) return;
    const files = body.files.map((file) => {
      if (!isJsonObject(file)) return file;
      const { contents: _contents, ...rest } = file;
      return rest;
    });
    const headers = new Headers(c.res.headers);
    headers.delete("content-length");
    // Hono copies every header of the response it replaces onto the new one,
    // which would bring back the full answer's length; clearing it first stops that.
    c.res = undefined;
    c.res = new Response(JSON.stringify({ ...body, files }), { status: 200, headers });
  });

  // The cache runs before the limiter, so a cache hit costs no quota: the
  // limit protects the shared skills.sh key, and a hit never reaches it.
  // Only the public Worker entry passes `cache`/`rateLimits`; the Node dev
  // server's routes fall straight through to `next()` on both.
  app.use("/api/v1/*", async (c, next) => {
    if (!cache) return next();
    // The cache key is the request's origin/path plus its normalized query -
    // GET-only, so a plain `Request` built from it is enough; no
    // method/body/headers to vary on.
    const normalized = normalizedSearch(c.req.path, c.req.url);
    const cacheKey = new Request(`${new URL(c.req.url).origin}${c.req.path}${normalized}`);
    const cached = await cache.match(cacheKey);
    if (cached) {
      c.res = cached.clone();
      return;
    }
    await next();
    if (c.res.status === 200) {
      const ttl = cacheTtlSecondsFor(c.req.path);
      // `c.res.clone()` tees the body so the cache and the eventual caller
      // each get their own independent stream - handing both the same
      // stream (e.g. `new Response(c.res.body, c.res)`) means whichever
      // reads first (here, `cache.put`) leaves the other's body consumed.
      const cacheable = c.res.clone();
      cacheable.headers.set("Cache-Control", `public, max-age=${ttl}`);
      // The quota headers describe this caller's request, not the answer.
      for (const name of RATE_LIMIT_HEADERS) cacheable.headers.delete(name);
      const putPromise = cache.put(cacheKey, cacheable);
      if (waitUntil) {
        waitUntil(putPromise);
      } else {
        await putPromise;
      }
    }
  });

  app.use("/api/v1/*", async (c, next) => {
    if (!rateLimits) return next();
    const rule =
      proxyRouteFor(c.req.path) === "detail" ? rateLimits.detail : rateLimits.listAndSearch;
    const key = c.req.header("CF-Connecting-IP") ?? "unknown";
    let allowed: boolean;
    try {
      allowed = (await rule.limiter.limit({ key })).success;
    } catch (error) {
      reportServerError?.(error, { kind: "unhandled" });
      return c.json({ error: "Skill browsing is temporarily unavailable" }, 503, {
        "Cache-Control": "no-store",
      });
    }
    // The binding says only pass or fail, so `Reset` is the latest the
    // current window can end, and `Remaining` is sent only when it is known: 0.
    const quota = {
      "X-RateLimit-Limit": String(rule.limit),
      "X-RateLimit-Reset": String(Math.ceil(Date.now() / 1000) + rule.periodSeconds),
    };
    if (!allowed) {
      return c.json({ error: "Too many requests" }, 429, {
        ...quota,
        "X-RateLimit-Remaining": "0",
        "Retry-After": String(rule.periodSeconds),
      });
    }
    await next();
    for (const [name, value] of Object.entries(quota)) c.res.headers.set(name, value);
  });

  app.get("/api/v1/skills", async (c) => {
    const result = await proxyGet(
      apiKey,
      "/skills",
      normalizedSearch(c.req.path, c.req.url),
      fetchImpl,
      reportServerError,
    );
    return proxyResponse(withoutBlockedSources(result));
  });

  app.get("/api/v1/skills/search", async (c) => {
    const result = await proxyGet(
      apiKey,
      "/skills/search",
      normalizedSearch(c.req.path, c.req.url),
      fetchImpl,
      reportServerError,
    );
    return proxyResponse(withoutBlockedSources(result));
  });

  app.get("/api/v1/skills/:source/:name/:slug?", async (c) => {
    const { source, name, slug } = c.req.param();
    const segments = slug === undefined ? [source, name] : [source, name, slug];
    if (hasMalformedSkillDetailEncoding(c.req.url) || !segments.every(decodesToSafePathSegment)) {
      return c.json({ error: "Invalid skill detail path" }, 400);
    }
    const result = await proxyGet(
      apiKey,
      `/skills/${segments.map((segment) => encodeURIComponent(segment)).join("/")}`,
      // The detail route forwards no query params to skills.sh; `contents`
      // is applied by the proxy itself.
      normalizedSearch(c.req.path, c.req.url),
      fetchImpl,
      reportServerError,
    );
    return proxyResponse(result);
  });

  app.get("/api/v1/*", (c) => c.json({ error: "Invalid skill detail path" }, 400));

  return app;
}
