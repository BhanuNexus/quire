#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

mkdir -p "$tmp/packaging" "$tmp/crates/quire-ai"
cp "$root/packaging/unpack-engine.sh" "$tmp/packaging/"
script="$tmp/packaging/unpack-engine.sh"
stand_in_pins="$tmp/crates/quire-ai"
target="x86_64-test-target"

hash() { if command -v sha256sum >/dev/null; then sha256sum < "$1"; else shasum -a 256 < "$1"; fi | cut -c1-64; }
upper() { tr 'a-f' 'A-F'; }

runner_temp_has_backslashes() { [[ -n "${RUNNER_TEMP:-}" && "$RUNNER_TEMP" == *\\* ]]; }
if runner_temp_has_backslashes; then
  asset_dir="$RUNNER_TEMP/quire-unpack-test-$$"
  trap 'rm -rf "$tmp" "$asset_dir"' EXIT
elif mkdir -p "$tmp/D:\\a\\_temp" 2>/dev/null; then
  asset_dir="$tmp/D:\\a\\_temp/engine"
else
  asset_dir="$tmp/engine"
fi
mkdir -p "$asset_dir"
printf 'quire-ai-engine test binary\n%.0s' {1..64} > "$tmp/bin"
gzip -9 -n -c "$tmp/bin" > "$asset_dir/quire-ai-engine-$target.gz"
gz="$asset_dir/quire-ai-engine-$target.gz"
gz_sha="$(hash "$gz")"
bin_sha="$(hash "$tmp/bin")"
size="$(wc -c < "$gz" | tr -d ' ')"

fails=0
pass() { echo "ok: $1"; }
fail() { echo "FAIL: $1" >&2; fails=$((fails + 1)); }
expect_ok() {
  local name="$1" out="$tmp/out/$1/quire-ai-engine"
  if printed="$("$script" "$gz" "$target" "$out" 2> "$tmp/err")" \
    && [[ "$printed" == "$out" ]] && cmp -s "$out" "$tmp/bin"; then
    pass "$name"
  else
    fail "$name: $(cat "$tmp/err")"
  fi
}
expect_fail() {
  local name="$1" want_error="$2"
  if "$script" "$gz" "$target" "$tmp/out/$name/quire-ai-engine" > /dev/null 2> "$tmp/err"; then
    fail "$name: accepted"
  elif ! grep -q -- "$want_error" "$tmp/err"; then
    fail "$name: wrong error: $(cat "$tmp/err")"
  else
    pass "$name"
  fi
}
pin() {
  local text_with_escapes="$1"
  printf '%b' "$text_with_escapes" > "$stand_in_pins/engine.sha256.$target"
}

pin "$gz_sha $size $bin_sha\n";                         expect_ok plain
pin "$gz_sha $size $bin_sha\r\n";                       expect_ok crlf
pin "$gz_sha $size $bin_sha";                           expect_ok no-final-newline
pin "$(upper <<< "$gz_sha") $size $(upper <<< "$bin_sha")\r\n"; expect_ok upper-case
pin "*$gz_sha $size *$bin_sha\r\n";                     expect_ok star-marker
pin "\\\\$gz_sha $size \\\\$bin_sha\n";                 expect_ok backslash-escape
pin "$gz_sha\t$size  $bin_sha \n";                      expect_ok tabs-and-spaces

pin "$bin_sha $size $bin_sha\n";                        expect_fail other-gz "doesn't match its pin"
pin "$gz_sha $size $gz_sha\n";                          expect_fail other-binary "unpacked engine for $target doesn't match"
pin "$gz_sha $size\n";                                  expect_fail short-pin "isn't"
pin "not-a-hash $size $bin_sha\n";                      expect_fail malformed-pin "isn't"
pin "";                                                 expect_fail empty-pin "isn't"
rm -f "$stand_in_pins/engine.sha256.$target";           expect_fail missing-pin "no engine pin"

x86="x86_64-unknown-linux-gnu"; arm="aarch64-unknown-linux-gnu"
printf '%s %s %s\n' "$bin_sha" "$size" "$bin_sha" > "$stand_in_pins/engine.sha256.$x86"
printf '%s %s %s\n' "$gz_sha" "$size" "$bin_sha" > "$stand_in_pins/engine.sha256.$arm"
if "$script" "$gz" "$arm" "$tmp/out/arm/quire-ai-engine" > /dev/null 2> "$tmp/err" \
  && ! "$script" "$gz" "$x86" "$tmp/out/x86/quire-ai-engine" > /dev/null 2>&1; then
  pass an-engine-passes-only-its-own-targets-pin
else
  fail "an-engine-passes-only-its-own-targets-pin: $(cat "$tmp/err")"
fi

if (( fails )); then echo "$fails failed" >&2; exit 1; fi
echo "all unpack-engine tests passed"
