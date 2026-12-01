#!/usr/bin/env bash
# Waits until the npm registry serves every named package at <version>, both
# its metadata and its tarball. Exits 1 after the timeout.
#
# npm answers a publish before it serves the new version, and it makes
# packages visible in its own order: for 0.4.1 the main package was visible a
# minute before its arm64 binary. An npx run in that window installs the main
# package without the binary (npm skips an optional dependency it cannot
# fetch, with no error). release.yml runs this between the platform packages
# and the main package. See https://github.com/sergical/skill-studio/issues/759.
set -euo pipefail

if [[ $# -lt 2 ]]; then
  echo "usage: $0 <version> <package>..." >&2
  exit 1
fi

version="$1"
shift
registry="${NPM_REGISTRY:-https://registry.npmjs.org}"
timeout_seconds="${WAIT_FOR_NPM_TIMEOUT_SECONDS:-1200}"
interval_seconds="${WAIT_FOR_NPM_INTERVAL_SECONDS:-15}"
deadline=$((SECONDS + timeout_seconds))

served() {
  local name="$1" tarball
  # --prefer-online skips npm's local metadata cache, which would hide a
  # version published after the first check.
  tarball="$(npm view "$name@$version" dist.tarball --registry "$registry" --prefer-online --fetch-timeout 30000 --fetch-retries 0 2> /dev/null)" || return 1
  [[ -n "$tarball" ]] || return 1
  curl -fsSL --head --max-time 30 -o /dev/null "$tarball"
}

pending=("$@")
while true; do
  waiting=()
  for name in "${pending[@]}"; do
    if served "$name"; then
      echo "$name@$version is served."
    else
      waiting+=("$name")
    fi
  done
  if [[ ${#waiting[@]} -eq 0 ]]; then
    exit 0
  fi
  if ((SECONDS >= deadline)); then
    echo "::error::npm did not serve ${waiting[*]} at $version within ${timeout_seconds}s." >&2
    exit 1
  fi
  echo "Waiting for npm to serve ${waiting[*]} at $version..."
  pending=("${waiting[@]}")
  sleep "$interval_seconds"
done
