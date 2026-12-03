// ============================================================================
// Skill Studio - Skills Proxy App tests
// Covers the runtime-neutral app factory: proxy path/query building, unsafe
// path rejection, query range checks, the detail route's `contents=false`,
// and the rate-limit/cache middleware the public Worker entry injects.
// Loopback servers exercise stalled and oversized upstream answers.
// ============================================================================

import { createServer } from "node:http";
import { once } from "node:events";
import type { AddressInfo } from "node:net";

import { afterEach, describe, expect, it, vi } from "vitest";
import { HTTPException } from "hono/http-exception";
import {
  createSkillsProxyApp,
  proxyGet,
  type RateLimiter,
  type RateLimitRules,
  type ResponseCache,
} from "./skills-proxy-app";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("proxyGet", () => {
  it("sends the bearer token and relays the upstream's status and body", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response(JSON.stringify({ data: [] }), { status: 200 }));

    const result = await proxyGet("sk-test", "/skills", "?page=0", fetchMock);

    expect(fetchMock).toHaveBeenCalledWith("https://skills.sh/api/v1/skills?page=0", {
      headers: { Authorization: "Bearer sk-test" },
      signal: expect.any(AbortSignal),
      redirect: "manual",
    });
    expect(result).toEqual({ status: 200, body: { data: [] } });
  });

  it.each([null, 200, 500])(
    "a stalled upstream returns a reported timeout instead of hanging, header status: %s",
    async (headerStatus) => {
      const server = createServer((_request, response) => {
        if (headerStatus !== null) {
          response.writeHead(headerStatus, { "Content-Type": "application/json" });
          response.write('{"data":');
        }
      });
      server.listen(0, "127.0.0.1");
      await once(server, "listening");
      // SAFETY: listening on a TCP host and port always returns AddressInfo.
      const address = server.address() as AddressInfo;
      const localFetch: typeof fetch = (_url, init) =>
        fetch(`http://127.0.0.1:${address.port}`, init);
      const report = vi.fn();
      try {
        const result = await proxyGet("fixture", "/skills", "", localFetch, report, 50);
        expect(result).toEqual({ status: 502, body: { error: "skills.sh request timed out" } });
        expect(report).toHaveBeenCalledTimes(1);
      } finally {
        server.closeAllConnections();
        await new Promise<void>((resolve, reject) =>
          server.close((error) => (error ? reject(error) : resolve())),
        );
      }
    },
  );

  it.each([429, 503])(
    "forwards %i and the retry time before skills.sh finishes the body",
    async (status) => {
      let finishBody: (() => void) | undefined;
      const server = createServer((_req, res) => {
        res.writeHead(status, { "Retry-After": "900", "Content-Type": "application/json" });
        res.flushHeaders();
        finishBody = () => res.end('{"error":"Upstream quota"}');
      });
      server.listen(0, "127.0.0.1");
      await once(server, "listening");
      // SAFETY: the server is listening on a TCP address after the listening event.
      const { port } = server.address() as AddressInfo;
      const app = createSkillsProxyApp({
        apiKey: "fixture",
        fetch: (_url, init) => fetch(`http://127.0.0.1:${port}`, init),
      });
      try {
        const response = await app.request("http://localhost/api/v1/skills/owner/repo/example");
        expect(response.status).toBe(status);
        expect(response.headers.get("Retry-After")).toBe("900");
        finishBody?.();
        expect(await response.json()).toEqual({ error: "Upstream quota" });
      } finally {
        server.closeAllConnections();
        await new Promise<void>((resolve) => server.close(() => resolve()));
      }
    },
  );

  // Flow: skills.sh streams an answer far larger than any real skill.
  // Expectation: the proxy stops reading at the limit and answers 502 at once.
  // Failure: the Worker buffers the whole body, or waits out the 8 s timeout.
  it("stops reading an upstream body at the byte limit and answers with a clear 502", async () => {
    const server = createServer((_request, response) => {
      response.writeHead(200, { "Content-Type": "application/json" });
      const chunk = `"${"x".repeat(1024)}",`;
      response.write('{"data":[');
      const timer = setInterval(() => response.write(chunk), 1);
      response.on("close", () => clearInterval(timer));
    });
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    // SAFETY: listening on a TCP host and port always returns AddressInfo.
    const address = server.address() as AddressInfo;
    const localFetch: typeof fetch = (_url, init) =>
      fetch(`http://127.0.0.1:${address.port}`, init);
    const report = vi.fn();
    try {
      const result = await proxyGet("fixture", "/skills", "", localFetch, report, 5000, 64 * 1024);
      expect(result).toEqual({
        status: 502,
        body: { error: "skills.sh answer is larger than the 65536-byte limit" },
      });
      expect(report).toHaveBeenCalledWith(expect.any(Error), { kind: "upstream" });
    } finally {
      server.closeAllConnections();
      await new Promise<void>((resolve, reject) =>
        server.close((error) => (error ? reject(error) : resolve())),
      );
    }
  });

  // Flow: the connection to skills.sh drops while a detail answer downloads.
  // Expectation: a 502 that is not cached, so the next request tries again.
  // Failure: an error is served as a 200 from the cache for an hour.
  it("answers a download that breaks part way with an uncached 502", async () => {
    const server = createServer((_request, response) => {
      response.writeHead(200, { "Content-Type": "application/json" });
      response.write('{"files":[', () => response.destroy());
    });
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    // SAFETY: listening on a TCP host and port always returns AddressInfo.
    const address = server.address() as AddressInfo;
    const cache = fakeCache();
    const app = createSkillsProxyApp({
      apiKey: "fixture",
      fetch: (_url, init) => fetch(`http://127.0.0.1:${address.port}`, init),
      cache,
    });
    try {
      const response = await app.request("http://localhost/api/v1/skills/obra/tdd/tdd");
      expect(response.status).toBe(502);
      expect(cache.size).toBe(0);
    } finally {
      server.closeAllConnections();
      await new Promise<void>((resolve, reject) =>
        server.close((error) => (error ? reject(error) : resolve())),
      );
    }
  });

  it("a completed upstream request clears its deadline so success leaves no timer", async () => {
    vi.useFakeTimers();
    try {
      const before = vi.getTimerCount();
      await proxyGet("fixture", "/skills", "", async () => Response.json({ data: [] }));
      expect(vi.getTimerCount()).toBe(before);
    } finally {
      vi.useRealTimers();
    }
  });

  // Flow: skills.sh answers a proxied GET with a redirect.
  // Expectation: the proxy returns 502 and never follows the Location.
  // Failure: the bearer key or the response of another host reaches the app.
  it.each([
    new Response(null, { status: 302, headers: { Location: "https://evil.example/" } }),
    Response.redirect("https://evil.example/", 307),
  ])("refuses an upstream redirect instead of following it", async (redirect) => {
    const fetchMock = vi.fn().mockResolvedValue(redirect);
    const reportServerError = vi.fn();

    const result = await proxyGet("sk-test", "/skills", "", fetchMock, reportServerError);

    expect(fetchMock).toHaveBeenCalledOnce();
    expect(result).toEqual({ status: 502, body: { error: "skills.sh redirected the request" } });
    expect(reportServerError).toHaveBeenCalledOnce();
  });

  it("relays a non-2xx upstream response as-is", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response(JSON.stringify({ error: "unauthorized" }), { status: 401 }));

    const result = await proxyGet("sk-bad", "/skills", "", fetchMock);

    expect(result).toEqual({ status: 401, body: { error: "unauthorized" } });
  });

  it("maps a failed fetch to a synthetic error body instead of throwing", async () => {
    const fetchMock = vi.fn().mockRejectedValue(new Error("getaddrinfo ENOTFOUND skills.sh"));

    const result = await proxyGet("sk-test", "/skills", "", fetchMock);

    expect(result.status).toBe(502);
    expect(result.body).toEqual({ error: "Failed to reach skills.sh" });
  });
});

describe("GET /api/v1/skills/:owner/:repo/:slug", () => {
  it.each([
    "/api/v1/skills/%2E%2E/repo/slug",
    "/api/v1/skills/owner/repo%2Fescape/slug",
    "/api/v1/skills/owner/repo%252Fescape/slug",
    "/api/v1/skills/owner/repo/%2E%2E",
    "/api/v1/skills/owner/repo/%252E%252E",
    "/api/v1/skills/owner/repo/skill%5Cname",
    "/api/v1/skills/owner/repo/skill%255Cname",
    "/api/v1/skills/owner/repo/%E0%A4%A",
  ])("rejects unsafe encoded segments before fetch: %s", async (path) => {
    const fetchMock = vi.fn();

    const response = await createSkillsProxyApp({
      apiKey: "sk-secret",
      fetch: fetchMock,
    }).request(`http://localhost${path}`);

    expect(response.status).toBe(400);
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("serves a well-known skill from its catalog id", async () => {
    const fetchMock = vi.fn().mockResolvedValue(Response.json({ id: "mintlify.com/mintlify" }));
    const response = await createSkillsProxyApp({ apiKey: "test", fetch: fetchMock }).request(
      "http://localhost/api/v1/skills/mintlify.com/mintlify",
    );
    expect(response.status).toBe(200);
    expect(await response.json()).toEqual({ id: "mintlify.com/mintlify" });
    expect(fetchMock.mock.calls[0][0]).toBe(
      "https://skills.sh/api/v1/skills/mintlify.com/mintlify",
    );
  });

  it("encodes decoded safe segments once and drops the query, since the detail route takes none", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response(JSON.stringify({ skill: "ok" }), { status: 200 }));

    const response = await createSkillsProxyApp({ apiKey: "sk-secret", fetch: fetchMock }).request(
      "http://localhost/api/v1/skills/org%20name/repo%2Btools/skill%25%40v1?ref=a%2Fb",
    );

    expect(response.status).toBe(200);
    expect(fetchMock).toHaveBeenCalledWith(
      "https://skills.sh/api/v1/skills/org%20name/repo%2Btools/skill%25%40v1",
      {
        headers: { Authorization: "Bearer sk-secret" },
        signal: expect.any(AbortSignal),
        redirect: "manual",
      },
    );
  });
});

describe("GET /api/v1/skills/:owner/:repo/:slug?contents=false", () => {
  const detail = {
    id: "obra/tdd/tdd",
    installs: 7,
    hash: "abc",
    files: [
      { path: "SKILL.md", contents: "Write the test first." },
      { path: "scripts/run.sh", contents: "echo run" },
    ],
  };

  // Flow: a caller wants a skill's install count and file list, not its text.
  // Expectation: the same answer with each file's contents left out, while a
  // plain request still gets the contents; both come from one upstream call.
  // Failure: the light answer still carries every file, or costs another fetch.
  it("leaves out file contents on request and shares one cached copy with the full answer", async () => {
    const fetchMock = vi.fn().mockImplementation(async () => Response.json(detail));
    const app = createSkillsProxyApp({ apiKey: "sk-secret", fetch: fetchMock, cache: fakeCache() });

    const full = await app.request("http://localhost/api/v1/skills/obra/tdd/tdd");
    const light = await app.request("http://localhost/api/v1/skills/obra/tdd/tdd?contents=false");

    expect(light.status).toBe(200);
    const lightBytes = (await light.clone().arrayBuffer()).byteLength;
    expect(light.headers.get("content-length") ?? String(lightBytes)).toBe(String(lightBytes));
    expect(await light.json()).toEqual({
      id: "obra/tdd/tdd",
      installs: 7,
      hash: "abc",
      files: [{ path: "SKILL.md" }, { path: "scripts/run.sh" }],
    });
    expect(await full.json()).toEqual(detail);
    expect(fetchMock).toHaveBeenCalledOnce();
    expect(fetchMock).toHaveBeenCalledWith(
      "https://skills.sh/api/v1/skills/obra/tdd/tdd",
      expect.anything(),
    );
  });
});

describe("query value checks", () => {
  // Flow: a caller sends a page, page size or result limit the proxy does not
  // take, or a `contents` flag that is neither true nor false.
  // Expectation: a 400 naming the accepted values, before the cache, the
  // limiter or skills.sh sees it.
  // Failure: junk values reach skills.sh on the shared key or spend quota.
  it.each([
    ["/api/v1/skills?page=-1", "page must be a whole number from 0 to 10000"],
    ["/api/v1/skills?page=1.5", "page must be a whole number from 0 to 10000"],
    ["/api/v1/skills?page=10001", "page must be a whole number from 0 to 10000"],
    ["/api/v1/skills?per_page=0", "per_page must be a whole number from 1 to 100"],
    ["/api/v1/skills?per_page=500", "per_page must be a whole number from 1 to 100"],
    ["/api/v1/skills/search?q=x&limit=abc", "limit must be a whole number from 1 to 100"],
    ["/api/v1/skills/search?q=x&limit=101", "limit must be a whole number from 1 to 100"],
    ["/api/v1/skills/obra/tdd/tdd?contents=no", "contents must be true or false"],
  ])("refuses %s", async (path, error) => {
    const fetchMock = vi.fn();
    const limit = vi.fn();
    const match = vi.fn();
    const response = await createSkillsProxyApp({
      apiKey: "sk-secret",
      fetch: fetchMock,
      rateLimits: limits({ limit }, { limit }),
      cache: { match, put: vi.fn() },
    }).request(`http://localhost${path}`);

    expect(response.status).toBe(400);
    expect(await response.json()).toEqual({ error });
    expect(fetchMock).not.toHaveBeenCalled();
    expect(limit).not.toHaveBeenCalled();
    expect(match).not.toHaveBeenCalled();
  });

  it("sends the desktop's own values on unchanged and treats a padded number as the same page", async () => {
    const fetchMock = vi.fn().mockImplementation(async () => Response.json({ data: [] }));
    const app = createSkillsProxyApp({ apiKey: "sk-secret", fetch: fetchMock, cache: fakeCache() });

    const response = await app.request(
      "http://localhost/api/v1/skills?view=all-time&page=3&per_page=50",
    );
    await app.request("http://localhost/api/v1/skills?view=all-time&page=003&per_page=50");
    await app.request("http://localhost/api/v1/skills/search?q=tdd&limit=50");

    expect(response.status).toBe(200);
    expect(fetchMock.mock.calls.map(([url]) => url)).toEqual([
      "https://skills.sh/api/v1/skills?page=3&per_page=50&view=all-time",
      "https://skills.sh/api/v1/skills/search?limit=50&q=tdd",
    ]);
  });
});

/** An in-memory `RateLimiter` fake: `refuseAfter` requests succeed, then
 * every later `limit()` call for any key refuses - enough to prove the
 * middleware wiring without a real Workers Rate Limiting binding. */
function fakeLimiter(refuseAfter: number): RateLimiter & { calls: number } {
  const state = { calls: 0 };
  return {
    get calls() {
      return state.calls;
    },
    async limit() {
      state.calls += 1;
      return { success: state.calls <= refuseAfter };
    },
  };
}

/** The Worker's two limits around fakes: list and search share 60 a minute,
 * the detail route gets 30. */
function limits(
  listAndSearch: RateLimiter,
  detail: RateLimiter = fakeLimiter(Infinity),
): RateLimitRules {
  return {
    listAndSearch: { limiter: listAndSearch, limit: 60, periodSeconds: 60 },
    detail: { limiter: detail, limit: 30, periodSeconds: 60 },
  };
}

/** An in-memory `ResponseCache` fake keyed by request URL, matching just
 * enough of the Workers Cache API (`caches.default`) for these tests. The
 * real Cache API's `put` reads the response body to completion - mirrored
 * here (instead of `response.clone()`) so a production bug that hands the
 * live response's body to both the caller and the cache fails the same way
 * it would against a real Worker: with a "body already used" error. */
function fakeCache(): ResponseCache & { size: number } {
  const store = new Map<string, { body: ArrayBuffer; status: number; headers: Headers }>();
  return {
    get size() {
      return store.size;
    },
    async match(request) {
      const cached = store.get(request.url);
      if (!cached) return undefined;
      // The Workers cache answers with the stored body's length.
      const headers = new Headers(cached.headers);
      headers.set("content-length", String(cached.body.byteLength));
      return new Response(cached.body, { status: cached.status, headers });
    },
    async put(request, response) {
      const body = await response.arrayBuffer();
      store.set(request.url, { body, status: response.status, headers: response.headers });
    },
  };
}

describe("rate limit middleware", () => {
  it("returns 429 with Retry-After and the quota headers when the limiter refuses, without calling upstream", async () => {
    const fetchMock = vi.fn();
    const before = Math.ceil(Date.now() / 1000);

    const response = await createSkillsProxyApp({
      apiKey: "sk-secret",
      fetch: fetchMock,
      rateLimits: limits(fakeLimiter(0)),
    }).request("http://localhost/api/v1/skills");

    expect(response.status).toBe(429);
    expect(response.headers.get("Retry-After")).toBe("60");
    expect(response.headers.get("X-RateLimit-Limit")).toBe("60");
    expect(response.headers.get("X-RateLimit-Remaining")).toBe("0");
    const reset = Number(response.headers.get("X-RateLimit-Reset"));
    expect(reset).toBeGreaterThanOrEqual(before + 60);
    expect(reset).toBeLessThanOrEqual(Math.ceil(Date.now() / 1000) + 60);
    expect(await response.json()).toEqual({ error: "Too many requests" });
    expect(fetchMock).not.toHaveBeenCalled();
  });

  // Flow: the install-count scheduler fetches skill detail pages while the
  // Skill Store lists and searches.
  // Expectation: detail pages count against their own limit of 30 a minute,
  // list and search against 60, and each answer names its own limit.
  // Failure: detail pages drain the list quota, or the header names the wrong limit.
  it("counts the detail route against its own tighter limit", async () => {
    const listAndSearch = fakeLimiter(Infinity);
    const detail = fakeLimiter(0);
    const app = createSkillsProxyApp({
      apiKey: "sk-secret",
      fetch: async () => Response.json({ data: [] }),
      rateLimits: limits(listAndSearch, detail),
    });

    const refused = await app.request("http://localhost/api/v1/skills/obra/tdd/tdd");
    const listed = await app.request("http://localhost/api/v1/skills/search?q=tdd");

    expect(refused.status).toBe(429);
    expect(refused.headers.get("X-RateLimit-Limit")).toBe("30");
    expect(listed.status).toBe(200);
    expect(listed.headers.get("X-RateLimit-Limit")).toBe("60");
    expect(listed.headers.get("X-RateLimit-Reset")).toMatch(/^[0-9]+$/);
    expect([detail.calls, listAndSearch.calls]).toEqual([1, 1]);
  });

  it("does not rate limit /health, answering even when the limiter would refuse", async () => {
    const limiter = fakeLimiter(0);

    const response = await createSkillsProxyApp({
      apiKey: "sk-secret",
      rateLimits: limits(limiter, limiter),
    }).request("http://localhost/health");

    expect(response.status).toBe(200);
    expect(limiter.calls).toBe(0);
  });
});

describe("edge cache middleware", () => {
  it("serves a second identical request from the cache with no second upstream call", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response(JSON.stringify({ data: ["one"] }), { status: 200 }));
    const cache = fakeCache();
    const app = createSkillsProxyApp({ apiKey: "sk-secret", fetch: fetchMock, cache });

    const first = await app.request("http://localhost/api/v1/skills?view=all-time&page=0");
    const second = await app.request("http://localhost/api/v1/skills?view=all-time&page=0");

    expect(first.status).toBe(200);
    expect(await first.json()).toEqual({ data: ["one"] });
    expect(await second.json()).toEqual({ data: ["one"] });
    expect(fetchMock).toHaveBeenCalledOnce();
  });

  // Flow: the desktop asks again for a page the edge already has.
  // Expectation: the cached answer comes back without spending the caller's
  // quota, and carries no stored quota headers; a request the cache cannot
  // answer is still limited. The limit guards the shared skills.sh key, and
  // a cache hit never reaches it.
  // Failure: repeat views of cached pages lock a user out for a minute.
  it("serves a cached answer without spending quota and still limits a request that would reach skills.sh", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response(JSON.stringify({ data: ["one"] }), { status: 200 }));
    const limiter = fakeLimiter(1);
    const cache = fakeCache();
    const app = createSkillsProxyApp({
      apiKey: "sk-secret",
      fetch: fetchMock,
      rateLimits: limits(limiter),
      cache,
    });

    const first = await app.request("http://localhost/api/v1/skills?view=all-time&page=0");
    expect(first.status).toBe(200);
    expect(first.headers.get("X-RateLimit-Limit")).toBe("60");
    expect(first.headers.get("X-RateLimit-Remaining")).toBeNull();

    const cached = await app.request("http://localhost/api/v1/skills?view=all-time&page=0");
    expect(cached.status).toBe(200);
    expect(await cached.json()).toEqual({ data: ["one"] });
    expect(cached.headers.get("X-RateLimit-Limit")).toBeNull();
    expect(cached.headers.get("X-RateLimit-Reset")).toBeNull();

    const uncached = await app.request("http://localhost/api/v1/skills?view=all-time&page=1");
    expect(uncached.status).toBe(429);
    expect(limiter.calls).toBe(2);
    expect(fetchMock).toHaveBeenCalledOnce();
  });

  it("relays an upstream 404 without caching it", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response(JSON.stringify({ error: "not found" }), { status: 404 }));
    const cache = fakeCache();
    const app = createSkillsProxyApp({ apiKey: "sk-secret", fetch: fetchMock, cache });

    const response = await app.request("http://localhost/api/v1/skills/owner/repo/missing");

    expect(response.status).toBe(404);
    expect(cache.size).toBe(0);
    await app.request("http://localhost/api/v1/skills/owner/repo/missing");
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("relays an upstream 500 without caching it", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response(JSON.stringify({ error: "boom" }), { status: 500 }));
    const cache = fakeCache();
    const app = createSkillsProxyApp({ apiKey: "sk-secret", fetch: fetchMock, cache });

    const response = await app.request("http://localhost/api/v1/skills");

    expect(response.status).toBe(500);
    expect(cache.size).toBe(0);
  });

  it("drops a query param outside the route's allowlist before it reaches upstream", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response(JSON.stringify({ data: [] }), { status: 200 }));

    await createSkillsProxyApp({ apiKey: "sk-secret", fetch: fetchMock }).request(
      "http://localhost/api/v1/skills?page=0&x=cache-buster",
    );

    expect(fetchMock).toHaveBeenCalledWith(
      "https://skills.sh/api/v1/skills?page=0",
      expect.anything(),
    );
  });

  it("treats an unrelated extra param as the same cache entry, making one upstream call", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response(JSON.stringify({ data: ["one"] }), { status: 200 }));
    const cache = fakeCache();
    const app = createSkillsProxyApp({ apiKey: "sk-secret", fetch: fetchMock, cache });

    await app.request("http://localhost/api/v1/skills?page=0");
    await app.request("http://localhost/api/v1/skills?page=0&x=cache-buster-1");
    await app.request("http://localhost/api/v1/skills?page=0&x=cache-buster-2");

    expect(fetchMock).toHaveBeenCalledOnce();
  });

  it("treats the same params in a different order as the same cache entry, making one upstream call", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response(JSON.stringify({ data: ["one"] }), { status: 200 }));
    const cache = fakeCache();
    const app = createSkillsProxyApp({ apiKey: "sk-secret", fetch: fetchMock, cache });

    await app.request("http://localhost/api/v1/skills?view=all-time&page=0&per_page=20");
    await app.request("http://localhost/api/v1/skills?per_page=20&page=0&view=all-time");

    expect(fetchMock).toHaveBeenCalledOnce();
  });
});

describe("reportServerError", () => {
  it.each(["/api/v1/skills", "/api/v1/skills/search?q=x", "/api/v1/skills/owner/repo/slug"])(
    "an upstream fetch failure on %s is reported as upstream before the 502",
    async (path) => {
      const upstreamError = new Error("getaddrinfo ENOTFOUND skills.sh");
      const fetchMock = vi.fn().mockRejectedValue(upstreamError);
      const reportServerError = vi.fn();

      const response = await createSkillsProxyApp({
        apiKey: "sk-secret",
        fetch: fetchMock,
        reportServerError,
      }).request(`http://localhost${path}`);

      expect(response.status).toBe(502);
      expect(reportServerError).toHaveBeenCalledOnce();
      expect(reportServerError).toHaveBeenCalledWith(upstreamError, { kind: "upstream" });
    },
  );

  it("an upstream 500 answer is reported as upstream with the status, not the URL, in the message", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(new Response(JSON.stringify({ error: "boom" }), { status: 500 }));
    const reportServerError = vi.fn();

    const response = await createSkillsProxyApp({
      apiKey: "sk-secret",
      fetch: fetchMock,
      reportServerError,
    }).request("http://localhost/api/v1/skills");

    expect(response.status).toBe(500);
    expect(reportServerError).toHaveBeenCalledWith(expect.any(Error), { kind: "upstream" });
    // SAFETY: the previous assertion just confirmed the sole call's second argument is an Error.
    const [error] = reportServerError.mock.calls[0] as [Error];
    expect(error.message).not.toContain("skills.sh/api");
    expect(error.message).not.toContain("?");
  });

  it("an upstream 200 with a non-JSON body is reported as upstream, naming the status", async () => {
    const fetchMock = vi.fn().mockResolvedValue(new Response("not json", { status: 200 }));
    const reportServerError = vi.fn();

    const response = await createSkillsProxyApp({
      apiKey: "sk-secret",
      fetch: fetchMock,
      reportServerError,
    }).request("http://localhost/api/v1/skills");

    expect(response.status).toBe(200);
    expect(reportServerError).toHaveBeenCalledWith(expect.any(Error), { kind: "upstream" });
    // SAFETY: the previous assertion just confirmed the sole call's second argument is an Error.
    const [error] = reportServerError.mock.calls[0] as [Error];
    expect(error.message).toContain("200");
  });

  it("a route that throws returns a 500 without the message, reports it as unhandled, and logs it once", async () => {
    const stderrSpy = vi.spyOn(process.stderr, "write").mockImplementation(() => true);
    const reportServerError = vi.fn();
    const app = createSkillsProxyApp({ apiKey: "sk-secret", reportServerError });
    app.get("/boom", () => {
      throw new Error("secret detail");
    });

    const response = await app.request("http://localhost/boom");

    expect(response.status).toBe(500);
    const body = await response.json();
    expect(body).toEqual({ error: "Skill Studio server error" });
    expect(JSON.stringify(body)).not.toContain("secret detail");
    expect(reportServerError).toHaveBeenCalledWith(expect.any(Error), { kind: "unhandled" });
    expect(stderrSpy).toHaveBeenCalledOnce();
    stderrSpy.mockRestore();
  });

  it("a route that throws an HTTPException answers with its status and never reports it", async () => {
    const reportServerError = vi.fn();
    const app = createSkillsProxyApp({ apiKey: "sk-secret", reportServerError });
    app.get("/boom-418", () => {
      throw new HTTPException(418, { message: "teapot" });
    });

    const response = await app.request("http://localhost/boom-418");

    expect(response.status).toBe(418);
    expect(reportServerError).not.toHaveBeenCalled();
  });

  it("a missing error sink never breaks a failing request", async () => {
    const fetchMock = vi.fn().mockRejectedValue(new Error("getaddrinfo ENOTFOUND skills.sh"));
    const app = createSkillsProxyApp({ apiKey: "sk-secret", fetch: fetchMock });
    app.get("/boom", () => {
      throw new Error("secret detail");
    });

    const upstreamResponse = await app.request("http://localhost/api/v1/skills");
    const thrownResponse = await app.request("http://localhost/boom");

    expect(upstreamResponse.status).toBe(502);
    expect(thrownResponse.status).toBe(500);
  });
});

describe("non-GET requests to /api/v1/*", () => {
  it("rejects a write method with 405, without consulting the cache or calling upstream", async () => {
    const fetchMock = vi.fn().mockImplementation(async () => Response.json({ data: [] }));
    const cache = fakeCache();
    const match = vi.spyOn(cache, "match");
    const app = createSkillsProxyApp({ apiKey: "sk-secret", fetch: fetchMock, cache });
    expect((await app.request("http://localhost/api/v1/skills?page=0")).status).toBe(200);

    const response = await app.request("http://localhost/api/v1/skills?page=99", {
      method: "POST",
    });

    expect(response.status).toBe(405);
    expect(fetchMock).toHaveBeenCalledOnce();
    expect(match).toHaveBeenCalledOnce();
  });
});

describe("proxy hardening", () => {
  it("a proxy search emits one structured event without caller data", async () => {
    const write = vi.spyOn(process.stdout, "write").mockReturnValue(true);
    try {
      const app = createSkillsProxyApp({
        apiKey: "fixture-key",
        fetch: async () => Response.json({ data: [] }),
      });
      await app.request("http://localhost/api/v1/skills/search?q=private-search", {
        headers: { "CF-Connecting-IP": "203.0.113.1" },
      });
      expect(write).toHaveBeenCalledTimes(1);
      const line = String(write.mock.calls[0][0]);
      expect(JSON.parse(line)).toEqual({
        event: "proxy_request",
        method: "GET",
        route: "search",
        status: 200,
        duration_ms: expect.any(Number),
      });
      expect(line).not.toMatch(/private-search|fixture-key|203\.0\.113\.1/);
    } finally {
      write.mockRestore();
    }
  });

  // Flow: a caller sends an invented HTTP method to the proxy.
  // Expectation: the request log names it OTHER, from a fixed set of labels.
  // Failure: a caller can write any text into the proxy's logs.
  it("logs an unknown request method as OTHER instead of the caller's text", async () => {
    const write = vi.spyOn(process.stdout, "write").mockReturnValue(true);
    try {
      const app = createSkillsProxyApp({ apiKey: "fixture-key", fetch: vi.fn() });
      await app.request("http://localhost/api/v1/skills", { method: "INJECTEDLOGTEXT" });
      const methods = write.mock.calls.map((call) => JSON.parse(String(call[0])).method);
      expect(methods).toEqual(["OTHER"]);
    } finally {
      write.mockRestore();
    }
  });

  it("a malformed query is refused before cache and rate limiting instead of reaching upstream", async () => {
    const fetchMock = vi.fn();
    const limit = vi.fn();
    const match = vi.fn();
    const app = createSkillsProxyApp({
      apiKey: "fixture",
      fetch: fetchMock,
      rateLimits: limits({ limit }, { limit }),
      cache: { match, put: vi.fn() },
    });
    const response = await app.request("http://localhost/api/v1/skills/search?q=%E0%A4%A");
    expect(response.status).toBe(400);
    expect(fetchMock).not.toHaveBeenCalled();
    expect(limit).not.toHaveBeenCalled();
    expect(match).not.toHaveBeenCalled();
  });

  it("a caller without an edge IP shares the unknown bucket instead of bypassing the limiter", async () => {
    const limit = vi.fn().mockResolvedValue({ success: false });
    const app = createSkillsProxyApp({ apiKey: "fixture", rateLimits: limits({ limit }) });
    const response = await app.request("http://localhost/api/v1/skills");
    expect(response.status).toBe(429);
    expect(limit).toHaveBeenCalledWith({ key: "unknown" });
  });
});
