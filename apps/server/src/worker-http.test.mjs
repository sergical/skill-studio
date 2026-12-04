import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { expect, it } from "vitest";

// Exercise the same workerd and bundler versions as the project's Wrangler.
const require = createRequire(import.meta.url);
const wrangler = createRequire(require.resolve("wrangler"));
const { build } = wrangler("esbuild");
const { Miniflare, convertV4MiniflareOptions } = wrangler("miniflare");

it("delivers the retry time over HTTP while the upstream quota response is still open", async () => {
  const bundle = await build({
    entryPoints: [fileURLToPath(new URL("./worker.ts", import.meta.url))],
    bundle: true,
    format: "esm",
    platform: "neutral",
    conditions: ["workerd", "worker", "browser", "import"],
    mainFields: ["module", "main"],
    external: ["cloudflare:*", "node:*"],
    write: false,
  });
  let status = 429;
  let finishBody;
  const runtime = new Miniflare(
    convertV4MiniflareOptions({
      modules: true,
      script: bundle.outputFiles[0].text,
      compatibilityDate: "2026-09-18",
      compatibilityFlags: ["nodejs_compat"],
      host: "127.0.0.1",
      port: 0,
      cf: false,
      bindings: { SKILLS_SH_API_KEY: "fixture" },
      ratelimits: { RATE_LIMITER: { namespace_id: "1", simple: { limit: 60, period: 60 } } },
      outboundService: {
        node(_request, response) {
          response.writeHead(status, { "retry-after": "900", "content-type": "application/json" });
          response.flushHeaders();
          finishBody = () => response.end('{"error":"Upstream quota"}');
        },
      },
    }),
  );
  try {
    const address = await runtime.ready;
    for (status of [429, 503]) {
      const response = await fetch(new URL("/api/v1/skills/search?q=fixture", address), {
        headers: { dnt: "1" },
        signal: AbortSignal.timeout(12000),
      });
      expect(response.status).toBe(status);
      expect(response.headers.get("retry-after")).toBe("900");
      finishBody();
      finishBody = undefined;
      expect(await response.json()).toEqual({ error: "Upstream quota" });
    }
  } finally {
    finishBody?.();
    await runtime.dispose();
  }
}, 30000);
