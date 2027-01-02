#!/usr/bin/env bash
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
tool="$here/check-ci-green.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

ci_suite=1
release_suite=3
suite_of_neither_ci_nor_codeql=9

runs_ok='[
 {"name":"CI","event":"push","status":"completed","conclusion":"success","created_at":"2026-01-01T00:00:00Z","check_suite_id":1},
 {"name":"CodeQL","event":"push","status":"completed","conclusion":"success","created_at":"2026-01-01T00:00:00Z","check_suite_id":2},
 {"name":"Release","event":"workflow_dispatch","status":"completed","conclusion":"failure","created_at":"2026-01-01T00:00:00Z","check_suite_id":3}]'
check_run() {
  local name="$1" status="$2" conclusion_json="$3" started_at="$4" suite="${5:-$ci_suite}" app="${6:-github-actions}"
  local started_at_json="\"$started_at\""
  if [ "$started_at" = null ]; then started_at_json=null; fi
  printf '{"name":"%s","status":"%s","conclusion":%s,"started_at":%s,"app":{"slug":"%s"},"check_suite":{"id":%s}}' \
    "$name" "$status" "$conclusion_json" "$started_at_json" "$app" "$suite"
}
good="[$(check_run lint completed '"success"' 2026-01-01T00:01:00Z), $(check_run dco completed '"skipped"' 2026-01-01T00:01:00Z), $(check_run "test (windows-latest)" completed '"success"' 2026-01-01T00:01:00Z)]"

run() {
  local runs="$1" checks="$2"
  printf '%s' "$runs" > "$work/runs.json"; printf '%s' "$checks" > "$work/checks.json"
  CI_RUNS_FILE="$work/runs.json" CI_CHECK_RUNS_FILE="$work/checks.json" CI_ALSO_REQUIRED_FILE=/dev/null \
    "$tool" owner/repo abc123 > "$work/out.txt" 2>&1
}
expect_pass() { if ! run "${@:2}"; then echo "FAIL: $1 was refused"; cat "$work/out.txt"; exit 1; fi; echo "ok: $1"; }
expect_fail() { if run "${@:2}"; then echo "FAIL: $1 was accepted"; cat "$work/out.txt"; exit 1; fi; echo "ok: $1 is refused"; }

expect_pass "green CI, a skipped dco" "$runs_ok" "$good"
expect_fail "a failed check-run" "$runs_ok" "[$(check_run lint completed '"failure"' 2026-01-01T00:01:00Z)]"
expect_fail "a cancelled check-run" "$runs_ok" "[$(check_run lint completed '"cancelled"' 2026-01-01T00:01:00Z)]"
expect_fail "a neutral check-run" "$runs_ok" "[$(check_run CodeQL completed '"neutral"' 2026-01-01T00:01:00Z "$ci_suite" github-advanced-security)]"
expect_fail "a check-run still running" "$runs_ok" "[$(check_run lint in_progress null 2026-01-01T00:01:00Z)]"
expect_fail "no check-runs at all" "$runs_ok" "[]"
expect_fail "no CodeQL push run" '[{"name":"CI","event":"push","status":"completed","conclusion":"success","created_at":"2026-01-01T00:00:00Z","check_suite_id":1}]' "$good"
expect_fail "a CI push run that is still going" '[{"name":"CI","event":"push","status":"in_progress","conclusion":null,"created_at":"2026-01-01T00:00:00Z","check_suite_id":1},{"name":"CodeQL","event":"push","status":"completed","conclusion":"success","created_at":"2026-01-01T00:00:00Z","check_suite_id":2}]' "$good"
expect_pass "a failed check-run whose re-run passed" "$runs_ok" "[$(check_run lint completed '"failure"' 2026-01-01T00:01:00Z), $(check_run lint completed '"success"' 2026-01-01T00:09:00Z)]"
expect_fail "a re-run that failed after a pass" "$runs_ok" "[$(check_run lint completed '"success"' 2026-01-01T00:01:00Z), $(check_run lint completed '"failure"' 2026-01-01T00:09:00Z)]"
expect_pass "a failed Release dry run on the same commit" "$runs_ok" "${good%]}, $(check_run publish completed '"failure"' 2026-01-01T00:05:00Z "$release_suite")]"
ghas="${good%]}, $(check_run CodeQL completed '"failure"' 2026-01-01T00:01:00Z "$suite_of_neither_ci_nor_codeql" github-advanced-security)]"
expect_pass "the GHAS CodeQL pull-request check failing" "$runs_ok" "$ghas"
expect_pass "a failed Dependabot job" "${runs_ok%]}, {\"name\":\"dependabot\",\"event\":\"dynamic\",\"status\":\"completed\",\"conclusion\":\"success\",\"created_at\":\"2026-01-01T00:00:00Z\",\"check_suite_id\":9}]" "${good%]}, $(check_run advisories completed '"failure"' 2026-01-01T00:01:00Z "$suite_of_neither_ci_nor_codeql")]"
expect_pass "a Dependabot job still running" "$runs_ok" "${good%]}, $(check_run update in_progress null 2026-01-01T00:01:00Z "$suite_of_neither_ci_nor_codeql")]"
audit_failed='{"name":"Audit","event":"schedule","status":"completed","conclusion":"failure","created_at":"2026-01-01T00:00:00Z","check_suite_id":8}'
expect_pass "a failed weekly Audit (a warning only)" "${runs_ok%]}, $audit_failed]" "$good"
grep -q '::warning::The weekly dependency Audit' "$work/out.txt" || { echo "FAIL: no Audit warning"; cat "$work/out.txt"; exit 1; }
expect_fail "a queued re-run after a success" "$runs_ok" "[$(check_run lint completed '"success"' 2026-01-01T00:01:00Z), $(check_run lint queued null null "$ci_suite")]"
printf '%s' "$runs_ok" > "$work/runs.json"; printf '%s' "${good%]}, $(check_run advisories completed '"failure"' 2026-01-01T00:01:00Z "$suite_of_neither_ci_nor_codeql")]" > "$work/checks.json"
printf 'advisories  # test\n' > "$work/also.txt"
if CI_RUNS_FILE="$work/runs.json" CI_CHECK_RUNS_FILE="$work/checks.json" CI_ALSO_REQUIRED_FILE="$work/also.txt" "$tool" owner/repo abc123 > "$work/out.txt" 2>&1; then
  echo "FAIL: an opted-in failing check was accepted"; exit 1
fi
echo "ok: an opted-in check that failed is refused"
bad="[$(check_run lint completed '"failure"' 2026-01-01T00:01:00Z "$ci_suite")]"
expect_fail "a failed CI check-run" "$runs_ok" "$bad"
echo "All check-ci-green tests passed."
