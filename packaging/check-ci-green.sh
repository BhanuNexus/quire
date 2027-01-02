#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
usage: check-ci-green.sh <owner/repo> <sha>

Fails unless the CI and CodeQL workflows passed on the push of a commit, with every
check-run of those two runs a success or skipped. Other check-runs are printed as "info"
and decide only when packaging/ci-also-required.txt names them: one exact name per line,
with an optional "# why".

Needs jq, and gh with GH_TOKEN (checks: read, actions: read).
For tests, CI_RUNS_FILE and CI_CHECK_RUNS_FILE (JSON arrays) replace the two API reads,
and CI_ALSO_REQUIRED_FILE the list of names.
EOF
}
if [ "${1:-}" = --help ]; then usage; exit 0; fi

repo="${1:?usage: check-ci-green.sh <owner/repo> <sha>}"
sha="${2:?usage: check-ci-green.sh <owner/repo> <sha>}"
here="$(cd "$(dirname "$0")" && pwd)"
runs_fields='{name, event, status, conclusion, created_at, check_suite_id}'
checks_fields='{name, status, conclusion, started_at, app: {slug: .app.slug}, check_suite: {id: .check_suite.id}}'
required=""
required_file="${CI_ALSO_REQUIRED_FILE:-$here/ci-also-required.txt}"
if [ -f "$required_file" ]; then
  while IFS= read -r line || [ -n "$line" ]; do
    name="${line%%#*}"
    name="$(printf '%s' "$name" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//')"
    [ -n "$name" ] || continue
    required+="$name"$'\n'
    echo "Also required (packaging/ci-also-required.txt): $name"
  done < "$required_file"
fi

if [ -n "${CI_RUNS_FILE:-}" ]; then
  runs="$(jq "map($runs_fields)" "$CI_RUNS_FILE")"
else
  runs="$(gh api --paginate "repos/$repo/actions/runs?head_sha=$sha&per_page=100" --jq ".workflow_runs[] | $runs_fields" | jq -s .)"
fi
if [ -n "${CI_CHECK_RUNS_FILE:-}" ]; then
  checks="$(jq "map($checks_fields)" "$CI_CHECK_RUNS_FILE")"
else
  checks="$(gh api --paginate "repos/$repo/commits/$sha/check-runs?per_page=100" --jq ".check_runs[] | $checks_fields" | jq -s .)"
fi

problems=0

for workflow in CI CodeQL; do
  state="$(jq -r --arg w "$workflow" '
    [.[] | select(.name == $w and .event == "push")] | sort_by(.created_at) | last
    | if . == null then "no run" elif .status != "completed" then "still " + .status else .conclusion end' <<< "$runs")"
  if [ "$state" = success ]; then
    echo "Workflow $workflow: success on the push of $sha"
  else
    echo "::error::Workflow $workflow on the push of $sha: $state (it must have succeeded; wait for it, or fix and merge)" >&2
    problems=1
  fi
done

verdicts="$(jq -r --argjson runs "$runs" --arg required "$required" '
  ($runs | map(select((.name == "CI" or .name == "CodeQL") and .event == "push") | .check_suite_id)) as $suites
  | ($required | split("\n") | map(select(length > 0))) as $req
  | group_by(.name + "|" + (.app.slug // "") + "|" + ((.check_suite.id | tostring)))
  | "9999" as $later_than_any_start
  | map(max_by(.started_at // $later_than_any_start))
  | map(. + {judged: ((.check_suite.id | IN($suites[])) or (.name | IN($req[])))})
  | sort_by(.name)
  | .[]
  | (if .status != "completed" then "running"
     elif .conclusion == "success" or .conclusion == "skipped" then "ok"
     else "bad" end) as $v
  | [(if .judged then $v else "info" end), .name, (.app.slug // "?"), .status, (.conclusion // "-")] | @tsv' <<< "$checks")"

judged="$(printf '%s\n' "$verdicts" | grep -v '^info' | grep -c . || true)"
if [ "$judged" -eq 0 ]; then
  echo "::error::No check-runs of the CI and CodeQL push runs found on $sha" >&2
  problems=1
fi
printf '%s\n' "$verdicts" | sed '/^$/d' | while IFS=$'\t' read -r v name app status conclusion; do
  printf '  %-7s %-28s %-24s %s/%s\n' "$v" "$name" "$app" "$status" "$conclusion"
done
if printf '%s\n' "$verdicts" | grep -q '^\(bad\|running\)'; then
  printf '%s\n' "$verdicts" | grep '^\(bad\|running\)' | while IFS=$'\t' read -r v name app status conclusion; do
    echo "::error::Check-run '$name' ($app) is $status/$conclusion on $sha" >&2
  done
  problems=1
fi
audit="$(jq -r '[.[] | select(.name == "Audit")] | sort_by(.created_at) | last
  | if . == null then "none" elif .status != "completed" then "still " + .status else .conclusion end' <<< "$runs")"
if [ "$audit" = success ]; then
  echo "Weekly Audit run on this commit: success (it does not decide the result)."
elif [ "$audit" = none ]; then
  echo "No weekly Audit run on this commit (it does not decide the result)."
else
  echo "::warning::The weekly dependency Audit on $sha is: $audit. It does not block a release; read it before tagging (cargo deny check advisories)."
fi

if [ "$problems" -ne 0 ]; then
  echo "::error::CI did not pass on $sha, so it is not tagged. Nothing has been created." >&2
  exit 1
fi
echo "CI passed on $sha."
