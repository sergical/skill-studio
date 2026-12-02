# @skill-studio/server

Proxies skills.sh's authenticated `/api/v1` surface for the desktop app,
since skills.sh keys aren't per-account and the app can't ship one.

## Run

```bash
pnpm run dev:server   # from the repo root
```

The key lives in the repo-root `.env` as `SKILLS_SH_API_KEY` (not committed).
The server refuses to start without it. `PORT` defaults to `8787`, bound to
`127.0.0.1` only.

## Routes

- `GET /health` -> `{ ok: true }`, no upstream call
- `GET /api/v1/skills`, `GET /api/v1/skills/search`, `GET /api/v1/skills/:owner/:repo/:slug`
  -> proxied to `https://skills.sh/api/v1`, with these query parameters:
  - List: `page`, `per_page`, `view`
  - Search: `limit`, `q`
  - Detail: `contents=false` (not forwarded; see below)

The proxy keeps the first value for each allowed parameter and forwards the
parameters in the order shown.

It refuses, with `400` and an error naming the accepted values, and before the
cache, the rate limit or skills.sh sees the request:

- `page` outside 0 to 10000, `per_page` or `limit` outside 1 to 100, or any of
  them not written as plain digits. Values are refused, never clamped, so a
  caller never gets a different page than it asked for. `page=007` is sent as
  `page=7`.
- `contents` other than `true` or `false`.

`contents=false` on the detail route answers with each file's `path` but no
`contents`. Every other field is unchanged, and leaving the flag out keeps the
full answer the desktop reads. Both share one cached copy.

A skills.sh answer over 8 MiB is a `502` with
`{ "error": "skills.sh answer is larger than the 8388608-byte limit" }`. The
proxy stops reading at the limit. The largest detail answer measured on
2026-12-01 was 1.29 MB.

## Deploy to Cloudflare Workers

The same app also runs as a public Cloudflare Worker (`src/worker.ts`), for
release builds of the desktop app that don't have a local server to talk to
(see `SKILL_STUDIO_SERVER_URL` in the root `apps/desktop` release build). It's
hosted at `https://api.useskillstudio.com`. The Worker also has a
`workers.dev` endpoint because `workers_dev` is enabled. That setting
stays enabled pending owner review of the [deploy configuration](wrangler.jsonc)
and any callers of the endpoint.

The shortest path, from `apps/server`:

```bash
npx wrangler login
npx wrangler secret put SKILLS_SH_API_KEY   # paste the real skills.sh key when prompted
npx wrangler secret put SENTRY_DSN          # optional; without it error reporting is off
npm run deploy -w @skill-studio/server
```

When `SENTRY_DSN` is set, a failed skills.sh request, a skills.sh 5xx or non-JSON answer,
and an unhandled route error are sent to Sentry - never the user block, request headers,
cookies, query strings, request body, breadcrumbs, or the timezone context, and tracing
stays off.

The optional second path is `.github/workflows/deploy-server.yml`, which
redeploys on demand (`workflow_dispatch`) using `CLOUDFLARE_API_TOKEN` and
`CLOUDFLARE_ACCOUNT_ID` repo secrets - it never sees the skills.sh key.

The repo variable `SKILL_STUDIO_SERVER_URL` must be `https://api.useskillstudio.com`
for release builds. Set it only after the first deploy answers on `/health`.

### Abuse control

The Worker is public, so it adds two things the Node dev server doesn't need:

- **Rate limit**, per caller IP (`CF-Connecting-IP`), via Workers Rate
  Limiting bindings: 30 requests per 60 seconds on the detail route
  (`DETAIL_RATE_LIMITER`), whose answers carry every file, and 60 per 60
  seconds on list and search together (`RATE_LIMITER`). A cache hit is served
  first and costs no quota: the limit guards the shared skills.sh key, which a
  hit never reaches. A limited answer carries `X-RateLimit-Limit` and
  `X-RateLimit-Reset` (Unix seconds, the latest the current window can end). A
  refused request gets `429` with `Retry-After: 60` and
  `X-RateLimit-Remaining: 0`. The bindings report only pass or fail, so
  `X-RateLimit-Remaining` is not sent on an answer that passed. `RATE_LIMITS`
  in `src/worker.ts` must match `wrangler.jsonc`; a test checks it.
- **Edge cache**: successful (`200`) responses only, keyed by the
  request origin, path and the same filtered, ordered query sent upstream.
  The list and search routes cache for 300 seconds. The detail route caches
  for 3600 seconds. The cached copy keeps no `X-RateLimit-*` headers.
  `/health` is never rate limited or cached.
