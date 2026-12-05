#!/usr/bin/env bash
# Tells Sentry which commits a release holds and where our stack paths live
# on GitHub, then reads both back. Fails when Sentry would show a release
# without commits, or our frames without a link to sergical/skill-studio.
#
# Usage: sentry-release.sh <version> <rust build root>
#   <rust build root> is the checkout path of the macOS build that wrote the
#   dSYMs. Rust frames keep that absolute path: remapping it to a repo path
#   drops our own crates from the packed dSYM, so the mapping starts there.
set -euo pipefail

version="$1"
rust_root="$2"
commit="${GITHUB_SHA:?GITHUB_SHA is missing}"
repo=sergical/skill-studio
if [[ -z "${SENTRY_AUTH_TOKEN:-}" ]]; then
  echo "::error::SENTRY_AUTH_TOKEN is missing, so Sentry would show this release without commits or links to our code."
  exit 1
fi
export SENTRY_ORG=sergtech
release="$SENTRY_ORG/$version"
sentry() { pnpm exec sentry "$@"; }

sentry release create "$release" --project skill-studio-desktop-rust,skill-studio-desktop-react
sentry release set-commits "$release" --auto

# Sentry needs a non-empty root on both sides, so each top-level folder that
# holds our code gets its own mapping.
mappings="$(mktemp)"
jq -n --arg root "$rust_root" \
  '[{stackRoot: "\($root)/apps/", sourceRoot: "apps/"}, {stackRoot: "\($root)/crates/", sourceRoot: "crates/"}]' > "$mappings"
SENTRY_PROJECT=skill-studio-desktop-rust sentry code-mappings upload "$mappings" --repo "$repo" --default-branch main
jq -n '[{stackRoot: "apps/", sourceRoot: "apps/"}, {stackRoot: "packages/", sourceRoot: "packages/"}]' > "$mappings"
SENTRY_PROJECT=skill-studio-desktop-react sentry code-mappings upload "$mappings" --repo "$repo" --default-branch main

# The same lookup Sentry's issue page makes for a frame. Its `error` field can
# name another mapping that did not match, so only `sourceUrl` counts.
check_link() {
  local project="$1" query="$2" url
  url="$(sentry api "/projects/$SENTRY_ORG/$project/stacktrace-link/?$query&commitId=$commit" | jq -r '.sourceUrl // empty')"
  if [[ "$url" != "https://github.com/$repo/blob/"* ]]; then
    echo "::error::Sentry does not link $project frames to $repo ($query): '${url}'"
    return 1
  fi
  echo "$project: $url"
}
check_link skill-studio-desktop-rust "file=main.rs&absPath=$rust_root/apps/cli/src/main.rs&platform=native"
check_link skill-studio-desktop-react "file=apps/desktop/src/main.tsx&absPath=app:///assets/apps/desktop/src/main.tsx&platform=javascript"

# Sentry fetches the commits from GitHub after set-commits returns.
for _ in $(seq 30); do
  count="$(sentry release view "$release" --fresh --json --fields commitCount | jq -r '.commitCount // 0')"
  if ((count > 0)); then
    echo "$version has $count commits"
    exit 0
  fi
  sleep 10
done
echo "::error::$version still has no commits after 5 minutes."
exit 1
