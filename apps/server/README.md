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
  - Detail: none

The proxy keeps the first value for each allowed parameter and forwards the
parameters in the order shown.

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
cookies, query strings, request body, breadcrumbs or timezone. Production traces sample 10% of requests using route templates. DNT and Global Privacy Control turn off Sentry for the request.

The optional second path is `.github/workflows/deploy-server.yml`, which
redeploys on demand (`workflow_dispatch`) using `CLOUDFLARE_API_TOKEN` and
`CLOUDFLARE_ACCOUNT_ID` repo secrets - it never sees the skills.sh key.

The repo variable `SKILL_STUDIO_SERVER_URL` must be `https://api.useskillstudio.com`
for release builds. Set it only after the first deploy answers on `/health`.

### Pause catalog requests

From `apps/server`, run `npx wrangler secret put SKILL_STUDIO_PROXY_PAUSED` and
enter `1`. Catalog requests return HTTP 503 without reading the cache or
contacting skills.sh. The health check stays available. Resume traffic with
`npx wrangler secret delete SKILL_STUDIO_PROXY_PAUSED`. Both commands take
effect immediately for installed desktop versions. The switch survives Worker
code deployments. [Cloudflare Worker secrets](https://developers.cloudflare.com/workers/configuration/secrets/)

### Abuse control

The Worker is public, so it adds two things the Node dev server doesn't need:

- **Rate limit**: 60 requests per 60 seconds per caller IP
  (`CF-Connecting-IP`), via the Workers Rate Limiting binding. A refused
  request gets `429` with `Retry-After: 60`.
- **Edge cache**: successful (`200`) responses only, keyed by the
  request origin, path and the same filtered, ordered query sent upstream.
  The list and search routes cache for 300 seconds. The detail route caches
  for 3600 seconds. `/health` is never rate limited or cached.
