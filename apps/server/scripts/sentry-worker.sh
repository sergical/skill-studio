#!/usr/bin/env bash
# Tells Sentry what it needs to show the Worker's release, file, line and
# commit, then reads it back and fails when Sentry would not show them.
#
#   prepare <bundle>                     repo paths in the source map, debug IDs in the bundle (no token)
#   upload <bundle>                      source maps and the declared code mapping
#   release <version> <commit>           release, commits and production deploy, then the read-back
#
# <version> is the Cloudflare version ID the Worker reports as its release.
# SENTRY_AUTH_TOKEN is an organization token (org:ci). SENTRY_READ_TOKEN, a
# token with project:read, is used only for the stack-trace link lookup.
# SENTRY_PROJECT overrides the project for a rehearsal against a scratch project.
set -euo pipefail

server_dir=$(cd "$(dirname "$0")/.." && pwd)
repo_root=$(cd "$server_dir/../.." && pwd)
org=sergtech
project=${SENTRY_PROJECT:-skill-studio-api}
repo=sergical/skill-studio
# A frame's file as Sentry shows it once the source map resolves it.
known_frame=/apps/server/src/skills-proxy-app.ts
export SENTRY_ORG=$org SENTRY_PROJECT=$project SENTRY_CLI_NO_TELEMETRY=1

sentry() { "$repo_root/node_modules/.bin/sentry" "$@"; }

fail() {
  echo "::error::$1" >&2
  exit 1
}

prepare() {
  node "$repo_root/scripts/sentry/source-map-paths.ts" "$1"
  jq -e --arg file "$known_frame" '.sources | index($file)' "$1/worker.js.map" >/dev/null ||
    fail "The Worker source map does not name $known_frame."
  sentry sourcemap inject "$1"
}

upload() {
  sentry sourcemap upload "$1"
  sentry code-mappings upload "$server_dir/sentry-code-mappings.json" --repo "$repo" --default-branch main
}

release() {
  local version=$1 commit=$2
  sentry release create "$org/$version" --project "$project" --ref "$commit"
  # Sentry gives a release the commits after the previous release's commit, so a
  # redeploy of that same commit (a re-run) would get none. Name its own range then.
  local commits_spec="$repo@$commit" previous
  previous=$(sentry api "/projects/$org/$project/releases/?per_page=20" |
    jq -r --arg v "$version" '[.[] | select(.version != $v) | .ref // .lastCommit.id | select(.)][0] // empty')
  if [[ $previous == "$commit" ]]; then
    commits_spec="$repo@$(git -C "$repo_root" rev-parse "$commit^")..$commit"
  fi
  sentry release set-commits "$org/$version" --commit "$commits_spec"
  sentry release finalize "$org/$version"
  sentry release deploy "$org/$version" production --url https://api.useskillstudio.com

  # Sentry fetches the commits from GitHub after set-commits returns; in
  # rehearsals that took 2 to 6 minutes, and the count and the list did not
  # fill in at the same time.
  local commits=0
  for _ in $(seq 40); do
    commits=$(sentry api "/organizations/$org/releases/$version/" | jq '.commitCount // 0')
    ((commits > 0)) && break
    commits=$(sentry api "/organizations/$org/releases/$version/commits/" | jq length)
    ((commits > 0)) && break
    sleep 15
  done
  ((commits > 0)) || fail "Sentry release $version has no commits after 10 minutes."
  echo "Sentry release $version has $commits commits."

  # The link lookup needs project:read, which an organization token (org:ci) lacks.
  local response link
  response=$(SENTRY_AUTH_TOKEN="${SENTRY_READ_TOKEN:-${SENTRY_AUTH_TOKEN:-}}" \
    sentry api "/projects/$org/$project/stacktrace-link/?file=$known_frame&platform=javascript&commitId=$commit") ||
    fail "Sentry refused the stack-trace link lookup. Set the SENTRY_READ_TOKEN secret to a token with project:read."
  link=$(jq -r '.sourceUrl // ("none: " + (.error // "unknown"))' <<<"$response")
  [[ $link == "https://github.com/$repo/blob/$commit/apps/server/src/skills-proxy-app.ts" ]] ||
    fail "Sentry links $known_frame to $link, not to $repo at $commit."
  echo "Sentry links $known_frame to $link."
}

case "${1:-}" in
  prepare) prepare "$2" ;;
  upload) upload "$2" ;;
  release) release "$2" "$3" ;;
  *) fail "Usage: $0 prepare|upload <bundle> | release <version> <commit>" ;;
esac
