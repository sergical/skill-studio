#!/usr/bin/env python3
"""How long merged pull requests took, per week, for the weekly cost report.

Usage: tools/merge-times.py [--weeks 5]     (needs `gh` with read access)

Counts every pull request merged to main except Dependabot's, which nobody
asked for, straight from GitHub, so no week depends on a saved result. A week is the 7 days up to now.
Work time runs from the author date of the first commit to the merge; open
time from opening the pull request to the merge. The time from the owner's
request to the first commit is not here: only the owner's machines know it.
"""

import argparse
import json
import os
import statistics
import subprocess
from datetime import datetime, timedelta, timezone

SLOWER_PCT = 25
MIN_COUNT = 20
QUERY = """query($search: String!, $endCursor: String) {
  search(query: $search, type: ISSUE, first: 50, after: $endCursor) {
    pageInfo { hasNextPage endCursor }
    nodes { ... on PullRequest {
      number title url createdAt mergedAt
      commits(first: 1) { nodes { commit { authoredDate } } } } } } }"""


def time(text):
    return datetime.fromisoformat(text.replace("Z", "+00:00"))


def merged(repo, start, end):
    """One search per week: GitHub returns at most 1,000 results for a search."""
    search = f"repo:{repo} is:pr is:merged base:main -author:app/dependabot merged:{start:%Y-%m-%dT%H:%M:%SZ}..{end:%Y-%m-%dT%H:%M:%SZ}"
    out = subprocess.run(
        ["gh", "api", "graphql", "--paginate", "-f", f"query={QUERY}", "-f", f"search={search}",
         "--jq", ".data.search.nodes[]"], check=True, capture_output=True, text=True).stdout
    return [json.loads(line) for line in out.splitlines()]


def minutes(prs):
    work = [(time(p["mergedAt"]) - time(p["commits"]["nodes"][0]["commit"]["authoredDate"])).total_seconds() / 60 for p in prs]
    opened = [(time(p["mergedAt"]) - time(p["createdAt"])).total_seconds() / 60 for p in prs]
    return work, opened


def p90(values):
    return sorted(values)[int(0.9 * len(values))]


def report(weeks):
    """`weeks` is a list of (start, pull requests), newest first."""
    lines = ["## Time to merge", "",
             "| Week from | Merged | First commit to merge, median | Slowest tenth | Opened to merge, median | Slowest tenth |",
             "| --- | --: | --: | --: | --: | --: |"]
    for start, prs in weeks:
        cells = ["–"] * 4
        if prs:
            work, opened = minutes(prs)
            cells = [f"{round(v):,} min" for v in (statistics.median(work), p90(work), statistics.median(opened), p90(opened))]
        lines.append(f"| {start:%Y-%m-%d} | {len(prs)} | {' | '.join(cells)} |")
    (_, now), (_, before) = weeks[0], weeks[1]
    if min(len(now), len(before)) >= MIN_COUNT:
        new, old = statistics.median(minutes(now)[0]), statistics.median(minutes(before)[0])
        if new > old * (1 + SLOWER_PCT / 100):
            lines += ["", f"**Slower:** the median from first commit to merge rose from {round(old)} to {round(new)} minutes."]
    slowest = sorted(zip(minutes(now)[0], now), key=lambda row: -row[0])[:3]
    if slowest:
        lines += ["", "Slowest this week:", ""]
        lines += [f"- [#{p['number']}]({p['url']}) {p['title']}: {m / 60:.1f} hours" for m, p in slowest]
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--weeks", type=int, default=5, choices=range(2, 27), metavar="2-26")
    args = parser.parse_args()
    repo = os.environ.get("GITHUB_REPOSITORY", "sergical/skill-studio")
    now = datetime.now(timezone.utc)
    spans = [(now - timedelta(weeks=n + 1), now - timedelta(weeks=n)) for n in range(args.weeks)]
    print(report([(start, merged(repo, start, end)) for start, end in spans]))


if __name__ == "__main__":
    main()
