#!/usr/bin/env bash
set -u

if [ "${1:-}" = --help ]; then
  echo "usage: check-comment-labels.sh [REPO_ROOT]   fails on stale labels in the comments of the Rust sources"
  exit 0
fi

root="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
errors=0
dirs=()
for d in crates apps; do [ -d "$root/$d" ] && dirs+=("$root/$d"); done
[ "${#dirs[@]}" -gt 0 ] || { echo "error: no crates/ or apps/ under $root" >&2; exit 1; }

scan() {
  local msg="$1" perl_regex="$2" hits
  hits="$(grep -rnP --include='*.rs' -e "$perl_regex" "${dirs[@]}" 2>/dev/null | sed "s#^$root/##")"
  if [ -n "$hits" ]; then
    echo "error: $msg" >&2
    printf '%s\n' "$hits" | cut -c1-200 >&2
    errors=$((errors + 1))
  fi
}

stale_label='//.*(\bWS-[A-G]\b|\bF0\b(?!-notes))'
design_section_without_note='//.*[Dd]esign (0\.9 )?§'
section_without_note_or_rfc='//(?!.*(docs/design/|RFC)).*§[0-9A-G]'

scan "workstream or phase label in a comment (WS-A..WS-G, F0): name the feature instead" "$stale_label"
scan "\"design §\" in a comment: write the note and section, e.g. \`docs/design/0.9.md\` §C.4, or drop it" \
  "$design_section_without_note"
scan "bare § reference in a comment: put the note's path on the same line, e.g. \`docs/design/0.9.md\` §C.4" \
  "$section_without_note_or_rfc"

[ "$errors" = 0 ] || exit 1
echo "ok: no stale labels in comments"
