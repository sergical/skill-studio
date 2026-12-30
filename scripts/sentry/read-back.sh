#!/usr/bin/env bash
# Reads back from Sentry what a production build or deploy told it, and fails
# when Sentry would show that release without its commits or without a link
# from our stack frames to GitHub.
#
#   read-back.sh <project> <release> <commit> <frame>
#
# <frame> is a stack frame's file as Sentry shows it once the source map
# resolves it: the repository path with a leading slash.
# SENTRY_AUTH_TOKEN is an organization token (org:ci). SENTRY_READ_TOKEN, a
# token with project:read, is used only for the stack-trace link lookup.
set -euo pipefail

project=$1 version=$2 commit=$3 frame=$4
org=sergtech
repo=sergical/skill-studio
repo_root=$(cd "$(dirname "$0")/../.." && pwd)
export SENTRY_CLI_NO_TELEMETRY=1

sentry() { "$repo_root/node_modules/.bin/sentry" "$@"; }

fail() {
  echo "::error::$1" >&2
  exit 1
}

# Sentry fetches the commits from GitHub after set-commits returns; in
# rehearsals that took 2 to 6 minutes.
last=""
for _ in $(seq 40); do
  release=$(sentry api "/organizations/$org/releases/$version/") ||
    fail "Sentry did not return release $version: ${release//$'\n'/ }"
  last=$(jq -r '.lastCommit.id // empty' <<<"$release")
  [[ -n $last ]] && break
  sleep 15
done
[[ $last == "$commit" ]] ||
  fail "Sentry release $version ends at commit '${last:-none}', not $commit, after up to 10 minutes."
echo "Sentry release $version ends at commit $commit."

# The link lookup needs project:read, which an organization token (org:ci) lacks.
response=$(SENTRY_AUTH_TOKEN="${SENTRY_READ_TOKEN:-${SENTRY_AUTH_TOKEN:-}}" \
  sentry api "/projects/$org/$project/stacktrace-link/?file=$frame&platform=javascript&commitId=$commit") ||
  fail "Sentry refused the stack-trace link lookup. Set the SENTRY_READ_TOKEN secret to a token with project:read."
link=$(jq -r '.sourceUrl // ("none: " + (.error // "unknown"))' <<<"$response")
[[ $link == "https://github.com/$repo/blob/$commit$frame" ]] ||
  fail "Sentry links $frame to $link, not to $repo at $commit."
echo "Sentry links $frame to $link."
