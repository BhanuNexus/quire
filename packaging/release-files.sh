#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
usage: release-files.sh list   <version> [glob]         print the expected file names
       release-files.sh check  <dir> <version> [glob]   the files (matching the glob) are exactly the expected ones
       release-files.sh write  <dir> <version>          check, write SHA256SUMS and verify it
       release-files.sh verify <dir> <version>          the files are the expected ones and SHA256SUMS is right

The expected names are in packaging/release-files.txt, where <v> stands for the version. Needs GNU coreutils.
EOF
}

here="$(cd "$(dirname "$0")" && pwd)"
list_file="${RELEASE_FILES_LIST:-$here/release-files.txt}"
hash_of_an_empty_file="e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"

fail() { echo "::error::$*" >&2; exit 1; }

require_valid_version() {
  printf '%s' "$1" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$' \
    || fail "The version must look like 1.2.3 (got: $1)"
}

expected_names() {
  local v="$1" glob="${2:-*}" line
  while IFS= read -r line || [ -n "$line" ]; do
    line="${line%%#*}"
    line="${line//[[:space:]]/}"
    [ -n "$line" ] || continue
    line="${line//<v>/$v}"
    # shellcheck disable=SC2254 # the glob is meant to be a pattern
    case "$line" in $glob) printf '%s\n' "$line" ;; esac
  done < "$list_file"
}

names_besides_sha256sums() {
  local dir="$1" glob="${2:-*}" name
  while IFS= read -r name; do
    [ "$name" = SHA256SUMS ] && continue
    # shellcheck disable=SC2254
    case "$name" in $glob) printf '%s\n' "$name" ;; esac
  done < <(find "$dir" -mindepth 1 -maxdepth 1 -printf '%f\n') | LC_ALL=C sort
}

compare() {
  local exp="$1" got="$2" place_of_got="$3" missing extra
  missing="$(LC_ALL=C comm -23 <(printf '%s\n' "$exp") <(printf '%s\n' "$got") | sed '/^$/d')"
  extra="$(LC_ALL=C comm -13 <(printf '%s\n' "$exp") <(printf '%s\n' "$got") | sed '/^$/d')"
  if [ -n "$missing" ] || [ -n "$extra" ]; then
    [ -z "$missing" ] || echo "::error::Missing from $place_of_got: $(echo "$missing" | tr '\n' ' ')" >&2
    [ -z "$extra" ] || echo "::error::Not expected in $place_of_got (add it to packaging/release-files.txt if it is meant to be released): $(echo "$extra" | tr '\n' ' ')" >&2
    return 1
  fi
}

require_usable_list() {
  local v="$1" dups
  [ -n "$(expected_names "$v")" ] || fail "$list_file lists no files"
  dups="$(expected_names "$v" | LC_ALL=C sort | uniq -d)"
  [ -z "$dups" ] || fail "$list_file lists a name twice: $dups"
}

check() {
  local dir="$1" v="$2" glob="${3:-*}"
  [ -d "$dir" ] || fail "$dir is not a folder"
  require_valid_version "$v"
  require_usable_list "$v"
  compare "$(expected_names "$v" "$glob" | LC_ALL=C sort)" "$(names_besides_sha256sums "$dir" "$glob")" "$dir" \
    || fail "The files in $dir are not the release's files (packaging/release-files.txt)"
  echo "$dir holds exactly the $(expected_names "$v" "$glob" | wc -l | tr -d ' ') expected files."
}

verify() {
  local dir="$1" v="$2" sums names bad hash_two_spaces_and_plain_name='^[0-9a-f]{64}  [^/ *][^/ ]*$'
  check "$dir" "$v"
  sums="$dir/SHA256SUMS"
  [ -f "$sums" ] || fail "$sums is missing"
  [ -s "$sums" ] || fail "$sums is empty"
  bad="$(grep -Ev "$hash_two_spaces_and_plain_name" "$sums" || true)"
  [ -z "$bad" ] || fail "SHA256SUMS has lines that are not '<hash>  <file name>': $bad"
  names="$(sed 's/^[0-9a-f]\{64\}  //' "$sums")"
  if printf '%s\n' "$names" | grep -qx 'SHA256SUMS'; then
    fail "SHA256SUMS lists itself (0.13.1's did, with the hash of an empty file)"
  fi
  if grep -q "^$hash_of_an_empty_file " "$sums"; then
    fail "SHA256SUMS has a line with the hash of an empty file"
  fi
  [ -z "$(printf '%s\n' "$names" | LC_ALL=C sort | uniq -d)" ] || fail "SHA256SUMS names a file twice"
  compare "$(expected_names "$v" | LC_ALL=C sort)" "$(printf '%s\n' "$names" | LC_ALL=C sort)" SHA256SUMS \
    || fail "SHA256SUMS does not list exactly the release's files"
  (cd "$dir" && sha256sum --strict --check SHA256SUMS > /dev/null) \
    || { (cd "$dir" && sha256sum --check SHA256SUMS | grep -v ': OK$' >&2) || true; fail "sha256sum -c failed"; }
  echo "SHA256SUMS is correct: $(printf '%s\n' "$names" | wc -l | tr -d ' ') files, sha256sum -c passes."
}

write() {
  local dir="$1" v="$2" sums_outside_dir
  check "$dir" "$v"
  [ ! -e "$dir/SHA256SUMS" ] || fail "$dir/SHA256SUMS exists already"
  sums_outside_dir="$(mktemp)"
  (cd "$dir" && names_besides_sha256sums . | while IFS= read -r name; do sha256sum -- "$name"; done) > "$sums_outside_dir"
  mv "$sums_outside_dir" "$dir/SHA256SUMS"
  cat "$dir/SHA256SUMS"
  verify "$dir" "$v"
}

case "${1:-}" in
  list) [ $# -ge 2 ] || fail "usage: release-files.sh list <version> [glob]"; require_valid_version "$2"; expected_names "$2" "${3:-*}" ;;
  check) [ $# -ge 3 ] || fail "usage: release-files.sh check <dir> <version> [glob]"; check "$2" "$3" "${4:-*}" ;;
  write) [ $# -eq 3 ] || fail "usage: release-files.sh write <dir> <version>"; write "$2" "$3" ;;
  verify) [ $# -eq 3 ] || fail "usage: release-files.sh verify <dir> <version>"; verify "$2" "$3" ;;
  --help) usage ;;
  *) usage >&2; exit 2 ;;
esac
