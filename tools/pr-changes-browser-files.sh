#!/usr/bin/env bash
# Prints "true" when a pull request changes a file that the browser tests
# (web.yml `e2e`) or the desktop timing run (cost.yml `ui`) can load, and
# "false" when it changes only files they cannot: both run the frontend on the
# dev harness, which never starts the Rust backend.
#
#   tools/pr-changes-browser-files.sh           the pull request checked out by CI
#   tools/pr-changes-browser-files.sh --stdin   paths on standard input, one per line
#
# Any doubt prints "true": a run that is not a pull request, a checkout that
# is not GitHub's merge commit, a git error, an empty list, or a path that is
# not listed below. Rust reaches the browser only through generated files
# under packages/ and apps/desktop/src, which the `test` job keeps in sync
# (`types:check`), so a change there is a listed-nowhere path and runs.
set -uo pipefail

if [ "${1:-}" = "--stdin" ]; then
  files=$(cat)
elif [ "${GITHUB_EVENT_NAME:-}" != "pull_request" ]; then
  echo true
  exit 0
else
  # On a pull request CI checks out GitHub's merge commit: its first parent is
  # the base branch, so this is what the pull request adds to it. Needs
  # `fetch-depth: 2`. A moved file counts under its old and its new path.
  parents=$(git rev-list --parents -n 1 HEAD 2>/dev/null | wc -w)
  if [ "$parents" -ne 3 ] || ! files=$(git diff --name-only --no-renames HEAD^1 HEAD 2>/dev/null); then
    echo true
    exit 0
  fi
fi

[ -n "$files" ] || { echo true; exit 0; }

while IFS= read -r file; do
  case "$file" in
    # The limits and baselines that the Cost jobs read.
    docs/perf/*)
      echo true
      exit 0
      ;;
    crates/* | apps/cli/* | apps/mcp/* | apps/desktop/src-tauri/* | Cargo.toml | Cargo.lock | .cargo/*) ;;
    apps/server/* | packages/marketing/*) ;;
    docs/* | *.md | .agents/* | .gate/* | .githooks/* | scripts/gate/*) ;;
    *)
      echo true
      exit 0
      ;;
  esac
done <<< "$files"
echo false
