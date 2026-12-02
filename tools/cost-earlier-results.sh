#!/bin/sh
# cost-earlier-results.sh <main|schedule> <artifact> <folder>
# Downloads <artifact> from the latest successful Cost workflow run on main
# other than this one: a push run for "main" (what a PR compares with), a
# scheduled run for "schedule" (last week's report). Exits 1 when there is
# none. Needs GH_TOKEN with actions:read; used by .github/workflows/cost.yml.
set -eu
event=$1 artifact=$2 folder=$3
[ "$event" = main ] && event=push
run=$(gh run list --workflow cost.yml --branch main --event "$event" --status success \
  --limit 5 --json databaseId --jq "[.[] | select(.databaseId != ${GITHUB_RUN_ID:-0})][0].databaseId // empty")
[ -n "$run" ] || exit 1
gh run download "$run" --name "$artifact" --dir "$folder"
