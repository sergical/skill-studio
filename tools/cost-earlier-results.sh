#!/bin/sh
# cost-earlier-results.sh <main|schedule> <artifact> <folder> [count]
# Downloads <artifact> from the latest completed Cost workflow run on main,
# started before this one, that has it: a push run for "main" (what a PR compares
# with), a scheduled run for "schedule" (last week's report). A run whose
# check failed still counts when it uploaded the artifact. Prints the run's
# URL. With a count, downloads it from up to that many runs, each into
# <folder>/<run id>/<artifact>, and prints one URL per run (the timing gate
# compares with their median). Exit 0: downloaded. Exit 1: no earlier run has
# it (a first run). Exit 2: GitHub could not be asked, or a run has it and it
# could not be fetched. Needs GH_TOKEN with actions:read; used by
# .github/workflows/cost.yml.
set -u
event=$1 artifact=$2 folder=$3 count=${4:-}
[ "$event" = main ] && event=push
ids=$(gh run list --workflow cost.yml --branch main --event "$event" --status completed \
  --limit 40 --json databaseId --jq ".[] | select(.databaseId < ${GITHUB_RUN_ID:-99999999999999}) | .databaseId") || exit 2
fetched=0
for id in $ids; do
  found=$(gh api "repos/{owner}/{repo}/actions/runs/$id/artifacts" \
    --jq ".artifacts[] | select(.name == \"$artifact\" and (.expired | not)) | .id") || exit 2
  [ -n "$found" ] || continue
  if [ -n "$count" ]; then
    gh run download "$id" --name "$artifact" --dir "$folder/$id/$artifact" || exit 2
  else
    gh run download "$id" --name "$artifact" --dir "$folder" || exit 2
  fi
  echo "${GITHUB_SERVER_URL:-https://github.com}/${GITHUB_REPOSITORY:-sergical/skill-studio}/actions/runs/$id"
  fetched=$((fetched + 1))
  [ "$fetched" -ge "${count:-1}" ] && exit 0
done
[ "$fetched" -gt 0 ] && exit 0
exit 1
