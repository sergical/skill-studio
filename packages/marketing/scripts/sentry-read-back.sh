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

# Prints the status and conclusion of Cloudflare's newest production build of
# the commit, or "none none" when there is none. Cloudflare posts two checks
# for one build, both with the build's ID: one when it starts, which stays "in
# progress" for good, and one when it ends. A preview build of the same commit
# has the same check name; only the link of its end check says "previews".
site_build() {
  gh api -X GET "repos/$repo/commits/$commit/check-runs" -f check_name="$check_name" -f filter=all -f per_page=100 \
    --jq '[.check_runs[] | select(.app.slug == "cloudflare-workers-and-pages")]
      | group_by(.external_id)
      | map(select(all(.[]; .details_url | contains("/previews/") | not)))
      | map({started: (map(.started_at) | min), ended: (map(select(.status == "completed")) | first)})
      | sort_by(.started) | last
      | if . == null then "none none" elif .ended then "completed \(.ended.conclusion)" else "in_progress none" end'
}

# Cloudflare starts the build seconds after the push and finishes in about
# two minutes. It builds only pushes that change the site's watch paths.
status=none conclusion=none
for attempt in $(seq 80); do
  build=$(site_build)
  read -r status conclusion <<<"$build"
  [[ $status == completed ]] && break
  if [[ $status == none && $attempt -ge 12 ]]; then
    echo "::notice::Workers Builds did not build $commit for production in 3 minutes, so Sentry has nothing to read back."
    exit 0
  fi
  sleep 15
done
[[ $status == completed ]] || fail "The site build of $commit did not finish in 20 minutes."
[[ $conclusion == success ]] ||
  fail "The site build of $commit ended as '$conclusion', so Sentry has no release to read back."

"$repo_root/scripts/sentry/read-back.sh" skill-studio-marketing "$commit" "$commit" /packages/marketing/src/main.tsx
