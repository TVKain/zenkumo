#!/usr/bin/env bash
# The bench's numbers as a Markdown table, beside those of the last
# successful Bench run on main when there is one, so a slowdown shows.
# Only reports: runners vary too much from run to run to fail on it.
#
# Usage: bench-compare.sh RESULTS
#   RESULTS  this run's bench.json, or another job's file of the same kind;
#            the last run's file of the same name is compared
# Needs gh (with GH_TOKEN) and jq. GITHUB_RUN_ID is left out of the search.
set -euo pipefail

results=$1
prev_dir=$(mktemp -d)
trap 'rm -rf "$prev_dir"' EXIT

prev_run=$(gh run list --workflow bench.yml --branch main --status success --limit 20 \
  --json databaseId -q ".[] | select(.databaseId != ${GITHUB_RUN_ID:-0}) | .databaseId" | head -1)
prev=/dev/null
if [ -n "$prev_run" ] && gh run download "$prev_run" --pattern 'bench-*' --dir "$prev_dir" 2>/dev/null; then
  prev=$(find "$prev_dir" -name "$(basename "$results")" | head -1)
  [ -n "$prev" ] || prev=/dev/null
fi

if [ "$prev" = /dev/null ]; then
  echo "No earlier Bench run on main to compare with."
  echo
  echo "| Measure | Now |"
  echo "|---|---|"
  jq -r '"| \(.name) | \(.value) \(.unit) |"' "$results"
  exit 0
fi

echo "Against [run $prev_run]($GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$prev_run)."
echo
echo "| Measure | Now | Before | Change |"
echo "|---|---|---|---|"
jq -rn --slurpfile now "$results" --slurpfile before "$prev" '
  ($before | map({key: .name, value: .value}) | from_entries) as $was
  | $now[]
  | ($was[.name]) as $old
  | "| \(.name) | \(.value) \(.unit) | "
    + (if $old == null then "– | – |"
       else "\($old) \(.unit) | "
         + (if $old == 0 then "–"
            else (((.value - $old) / $old * 100) | if . >= 0 then "+" else "" end
                  + (. * 10 | round / 10 | tostring) + "%")
            end) + " |"
       end)'
