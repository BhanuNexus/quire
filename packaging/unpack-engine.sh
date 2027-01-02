#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
usage: unpack-engine.sh <quire-ai-engine-<target>.gz> <target> <out-file>

Unpacks the engine's release asset, checks it against crates/quire-ai/engine.sha256.<target>
("<gz-sha256> <gz-size> <binary-sha256>") and prints the unpacked path.
EOF
}
if [[ "${1:-}" == --help ]]; then usage; exit 0; fi
if [[ $# -lt 3 ]]; then usage >&2; exit 2; fi

gz="$1"
target="$2"
out="$3"
pin_file="$(dirname "$0")/../crates/quire-ai/engine.sha256.$target"

first_hash_in_lower_case() { tr -d '\r' | tr 'A-F' 'a-f' | grep -oE '[0-9a-f]{64}' | head -n 1 || true; }
sha256_ignoring_the_file_name() {
  if command -v sha256sum >/dev/null; then sha256sum < "$1" | first_hash_in_lower_case; else shasum -a 256 < "$1" | first_hash_in_lower_case; fi
}

[[ -f "$pin_file" ]] || { echo "no engine pin for $target ($pin_file)" >&2; exit 1; }
read -r want_gz _ want_bin _ < <(tr -d '\r' < "$pin_file") || true
want_gz="$(printf '%s' "${want_gz:-}" | first_hash_in_lower_case)"
want_bin="$(printf '%s' "${want_bin:-}" | first_hash_in_lower_case)"
[[ -n "$want_gz" && -n "$want_bin" ]] \
  || { echo "the engine pin for $target ($pin_file) isn't \"<gz-sha256> <gz-size> <binary-sha256>\"" >&2; exit 1; }
[[ -f "$gz" ]] || { echo "no engine asset at $gz" >&2; exit 1; }
got="$(sha256_ignoring_the_file_name "$gz")"
[[ "$got" == "$want_gz" ]] || { echo "$gz doesn't match its pin (sha256 $got, pinned $want_gz)" >&2; exit 1; }
mkdir -p "$(dirname "$out")"
gzip -dc "$gz" > "$out"
got="$(sha256_ignoring_the_file_name "$out")"
[[ "$got" == "$want_bin" ]] \
  || { echo "the unpacked engine for $target doesn't match its pin (sha256 $got, pinned $want_bin)" >&2; exit 1; }
chmod 755 "$out"
echo "$out"
