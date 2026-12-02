#!/bin/sh
# cost-earlier-results.sh <main|schedule> <artifact> <folder>
# Downloads <artifact> from the latest completed Cost workflow run on main,
# other than this one, that has it: a push run for "main" (what a PR compares
# with), a scheduled run for "schedule" (last week's report). A run whose
# check failed still counts when it uploaded the artifact. Prints the run's
# URL. Exit 0: downloaded. Exit 1: no earlier run has it (a first run).
# Exit 2: GitHub could not be asked. Needs GH_TOKEN with actions:read; used
# by .github/workflows/cost.yml.
set -u
event=$1 artifact=$2 folder=$3
[ "$event" = main ] && event=push
runs=$(gh run list --workflow cost.yml --branch main --event "$event" --status completed \
  --limit 10 --json databaseId,url \
  --jq "[.[] | select(.databaseId != ${GITHUB_RUN_ID:-0})][] | \"\(.databaseId) \(.url)\"") || exit 2
echo "$runs" | while read -r id url; do
  [ -n "$id" ] || continue
  if gh run download "$id" --name "$artifact" --dir "$folder" 2> /dev/null; then
    echo "$url"
    exit 3
  fi
done
# The loop runs in a subshell; exit 3 there means it found one.
[ $? -eq 3 ] && exit 0
exit 1
