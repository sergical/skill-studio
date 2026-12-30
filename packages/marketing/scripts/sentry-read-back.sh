#!/usr/bin/env bash
# Checks what Sentry shows for the marketing site that Cloudflare Workers
# Builds built from a main commit. The build (vite.config.ts) names the Sentry
# release after the commit and sends its commits, deploy and code mapping, but
# its only Sentry token may not look up a stack-trace link, so the read-back
# runs here, after the build, with the tokens GitHub holds.
#
#   sentry-read-back.sh <commit>
#
# GH_TOKEN reads the commit's checks. SENTRY_AUTH_TOKEN and SENTRY_READ_TOKEN
# are the ones scripts/sentry/read-back.sh names.
set -euo pipefail

commit=${1:-}
repo=sergical/skill-studio
check_name="Workers Builds: skill-studio-site"
repo_root=$(cd "$(dirname "$0")/../../.." && pwd)

fail() {
  echo "::error::$1" >&2
  exit 1
}

[[ $commit =~ ^[0-9a-f]{40}$ ]] || fail "Usage: $0 <full commit SHA>"

# Prints the status and conclusion of Cloudflare's build of the commit, or
# "none none" when it has not started one.
site_build() {
  gh api -X GET "repos/$repo/commits/$commit/check-runs" -f check_name="$check_name" -f filter=latest \
    --jq '[.check_runs[] | select(.app.slug == "cloudflare-workers-and-pages")][0] | "\(.status // "none") \(.conclusion // "none")"'
}

# Cloudflare starts the build seconds after the push and finishes in about
# two minutes. It builds only pushes that change the site's watch paths.
status=none conclusion=none
for attempt in $(seq 80); do
  read -r status conclusion <<<"$(site_build)"
  [[ $status == completed ]] && break
  if [[ $status == none && $attempt -ge 12 ]]; then
    echo "::notice::Workers Builds did not build $commit in 3 minutes, so Sentry has nothing to read back."
    exit 0
  fi
  sleep 15
done
[[ $status == completed && $conclusion == success ]] ||
  fail "The site build of $commit is '$status' with result '$conclusion' after up to 20 minutes, so Sentry has no release to read back."

"$repo_root/scripts/sentry/read-back.sh" skill-studio-marketing "$commit" "$commit" /packages/marketing/src/main.tsx
