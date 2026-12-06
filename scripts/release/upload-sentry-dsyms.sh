#!/usr/bin/env bash
set -euo pipefail

if [[ -z "${SENTRY_AUTH_TOKEN:-}" ]]; then
  echo "::error::SENTRY_AUTH_TOKEN is missing, so Sentry could not show file and line for this release's native frames."
  exit 1
fi

# Sentry links Rust frames through a code mapping that starts at this folder
# (see sentry-release.sh), so the debug files must name it as their build root.
build_root="${GITHUB_WORKSPACE:-$PWD}"

symbols=()
debug_ids=()
for binary in "$@"; do
  dsym="$binary.dSYM"
  binary_id=$(dwarfdump --uuid "$binary" | awk '{print $2}')
  dsym_id=$(dwarfdump --uuid "$dsym" | awk '{print $2}')
  if [[ -z "$binary_id" || "$binary_id" != "$dsym_id" ]]; then
    echo "::error::Debug UUID does not match the release binary: $binary"
    exit 1
  fi
  if ! { dwarfdump --debug-info "$dsym" || true; } | grep -qF "DW_AT_comp_dir	(\"$build_root\")"; then
    echo "::error::$dsym does not name $build_root as its build root, so Sentry cannot link its frames to GitHub."
    exit 1
  fi
  symbols+=("$dsym")
  debug_ids+=(--id "$binary_id")
done

# The release job also has Apple signing credentials. Give the uploader only its own token.
# The local UUID check above also covers retries when Sentry already has the files.
env -i HOME="$HOME" PATH="$PATH" SENTRY_AUTH_TOKEN="$SENTRY_AUTH_TOKEN" \
  SENTRY_ORG=sergtech SENTRY_PROJECT=skill-studio-desktop-rust \
  pnpm exec sentry debug-files upload --type dsym --wait-for 120 --require-all \
  "${debug_ids[@]}" "${symbols[@]}"
