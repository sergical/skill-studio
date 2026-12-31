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
  and `GET /api/v1/skills/:domain/:slug` for a well-known source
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

Other refusals, also before the cache and the rate limit:

- `400` `{ "error": "Invalid request path" }` for a path segment or query
  with bad percent encoding, an empty segment, a segment that decodes to
  `.`, `..`, a slash or a backslash, or an `/api/v1/` path that is not the
  list, search or detail route.
- `405` `{ "error": "Method not allowed" }` for any method other than `GET`
  under `/api/v1/`.

`contents=false` on the detail route answers with each file's `path` but no
`contents`. Every other field is unchanged, and leaving the flag out keeps the
full answer the desktop reads. Both share one cached copy.

### Blocked sources

Search and list answers leave out every skill whose `source` is in
[`src/blocked-sources.json`](src/blocked-sources.json), the sources known to
spread malware. The match is on the whole `owner/repo` or domain, in any letter
case. An answer can therefore hold fewer skills than `limit` or `per_page`. The
detail route is not filtered.

- To block a source, add it to the entry for its report, or add an entry with
  `why`, a `report` link and the date `added`. Block only a source with
  published or recorded evidence.
- To unblock a source listed by mistake, delete its line and say why in the PR.

The merge deploys the Worker; no app release is needed. Answers cached before
the deploy last up to 5 minutes more. An empty list or an entry that is not an
`owner/repo` or a domain throws when the module loads, so the tests and the
deploy fail and the last good version keeps running.

The app, the CLI and the MCP server build the same file in
([`reported_sources.rs`](../../crates/skill-studio-core/src/reported_sources.rs)).
An install that names a listed source installs nothing and says why, until the
person allows it (`add --allow-reported-source`, or `allow_reported_source` on
the MCP `install` tool). That check uses no network, so a new entry reaches them
with the next release. A skill that is already installed from a listed source
gets a warning (`diagnose` in the CLI and MCP, Warnings in the app), and an
update leaves it as it is: `update <name>` gives the same error, `update --all`
skips it and says why, and the same flag and field allow it.
`reported-source.example` is always listed there: it
shows the warning without naming a real account.

A skills.sh answer over 8 MiB is a `502` with
`{ "error": "skills.sh answer is larger than the 8388608-byte limit" }`. The
proxy stops reading at the limit. The largest detail answer measured on
2026-12-01 was 1.29 MB.

## Deploy to Cloudflare Workers

The same app also runs as a public Cloudflare Worker (`src/worker.ts`), for
release builds of the desktop app that don't have a local server to talk to
(see `SKILL_STUDIO_SERVER_URL` in the root `apps/desktop` release build). It's
hosted at `https://api.useskillstudio.com` only: `workers_dev` and
`preview_urls` are off in the [deploy configuration](wrangler.jsonc), so after
a deploy neither the Worker's `workers.dev` address nor its per-version
`workers.dev` URLs answer.

Set the secrets once, from `apps/server`, then deploy with the workflow:

```bash
pnpm exec wrangler login
pnpm exec wrangler secret put SKILLS_SH_API_KEY   # paste the real skills.sh key when prompted
pnpm exec wrangler secret put SENTRY_DSN          # optional; without it error reporting is off
gh workflow run deploy-server.yml                 # deploy, with Sentry source maps, commits and checks
```

`SENTRY_ENVIRONMENT` (a Worker variable or secret, unset by default) names the Sentry environment;
it defaults to `production`. `staging` samples every trace instead of 10%.

When `SENTRY_DSN` is set, a failed skills.sh request, an upstream 401, 429, 5xx or non-JSON answer,
and an unhandled route error are sent to Sentry - never the user block, request headers,
cookies, query strings, request body, breadcrumbs or timezone. Production traces sample 10% of requests using route templates. DNT and Global Privacy Control turn off Sentry for the request.

`.github/workflows/deploy-server.yml` deploys when a
change under `apps/server/` lands on `main`, and on demand
(`workflow_dispatch`), using the `CLOUDFLARE_API_TOKEN` and
`CLOUDFLARE_ACCOUNT_ID` repo secrets - it never sees the skills.sh key. It
needs the `SENTRY_AUTH_TOKEN` repo secret, an organization token (scope
`org:ci`), and fails without it. The GitHub link lookup needs `project:read`,
which an organization token lacks, so it uses the `SENTRY_READ_TOKEN` secret. [`scripts/sentry-worker.sh`](scripts/sentry-worker.sh)
names each source by its repository path (`/apps/server/src/…`) in the source
map, uploads it, declares the [code mapping](sentry-code-mappings.json), and
makes the Cloudflare version ID a Sentry release with its commits and a
production deploy. It then asks Sentry for the release's commits and for the
GitHub link of `apps/server/src/skills-proxy-app.ts`, and fails the job if
either is missing. A `wrangler deploy` by hand skips all of this, so Sentry
shows its errors without source lines or commits.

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

Each Cloudflare location limits uncached requests by caller IP
(`CF-Connecting-IP`). List and search share a limit of 60 requests per
minute. Detail has a separate limit of 30 per minute, including requests
with `contents=false`. The local Node server runs without these limits.

| Worker decision                                                 | Quota headers on the response                                               |
| --------------------------------------------------------------- | --------------------------------------------------------------------------- |
| Limiter allows the request                                      | `X-RateLimit-Limit` (60 or 30) and `X-RateLimit-Reset`                      |
| Limiter refuses the request (429)                               | The same two headers, plus `X-RateLimit-Remaining: 0` and `Retry-After: 60` |
| Cache hit, health check, or request returned before the limiter | None                                                                        |

If a cache miss reaches an unavailable rate limiter, the Worker returns HTTP 503 with
`{ "error": "Skill browsing is temporarily unavailable" }`. The Worker reports
the limiter error to Sentry and skips the upstream request. Check
`RATE_LIMITER` for list and search requests and `DETAIL_RATE_LIMITER` for
detail requests. Each binding must provide a callable `limit` method.

On a Worker rate-limit 429, wait the number of seconds in `Retry-After`
before retrying. The binding returns only a pass or fail decision. The Worker
therefore omits the remaining count on allowed requests. It calculates
`X-RateLimit-Reset` as the current Unix time in seconds rounded up, plus
one configured period. This is a conservative retry hint. The binding's
actual reset time is unavailable. [Cloudflare rate limiting](https://developers.cloudflare.com/workers/runtime-apis/bindings/rate-limit/)

The edge cache stores only successful (`200`) answers. It uses the request
origin, path and the same filtered, ordered query sent upstream. List and
search answers are cached for 300 seconds and detail answers for 3600 seconds.
A hit uses no quota. The health check always bypasses the cache.
