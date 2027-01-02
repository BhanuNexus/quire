#!/usr/bin/env bash
set -euo pipefail

if [[ "${1:-}" == --help ]]; then
  cat <<'EOF'
usage: packaging/windows/package.sh [gnu|msvc]                 the full edition
       EDITION=lite packaging/windows/package.sh [gnu|msvc]    Quire Lite

Builds dist/Quire-<version>-windows-x64-setup.exe and -portable.zip.
gnu (the default) cross-compiles from Linux or macOS with mingw-w64 and makensis;
msvc runs on Windows (Git Bash) with the MSVC toolchain and NSIS.

ENGINE_BIN=<quire-ai-engine.exe>            bundle this AI engine (the full edition only)
WINDOWS_CERT_PFX, WINDOWS_CERT_PASSWORD     sign with signtool, or osslsigncode on Linux
EOF
  exit 0
fi
cd "$(dirname "$0")/../.."

flavor="${1:-gnu}"
target="x86_64-pc-windows-$flavor"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
out="dist"
stage="$out/windows-stage"
edition="${EDITION:-full}"
case "$edition" in
  full) prefix="Quire"; brand="Quire"; features=() ;;
  lite) prefix="Quire-Lite"; brand="Quire Lite"; features=(--no-default-features) ;;
  *) echo "EDITION must be full or lite" >&2; exit 1 ;;
esac
name="$prefix-$version-windows-x64"

sign() {
  [[ -n "${WINDOWS_CERT_PFX:-}" ]] || return 0
  local f="$1"
  if command -v signtool >/dev/null 2>&1; then
    signtool sign /fd sha256 /tr http://timestamp.digicert.com /td sha256 \
      /f "$WINDOWS_CERT_PFX" /p "${WINDOWS_CERT_PASSWORD:-}" "$f"
  elif command -v osslsigncode >/dev/null 2>&1; then
    osslsigncode sign -pkcs12 "$WINDOWS_CERT_PFX" -pass "${WINDOWS_CERT_PASSWORD:-}" \
      -h sha256 -t http://timestamp.digicert.com -in "$f" -out "$f.signed" && mv "$f.signed" "$f"
  else
    echo "warning: WINDOWS_CERT_PFX set but no signtool/osslsigncode; leaving $f unsigned" >&2
  fi
}

rm -rf "$stage" && mkdir -p "$stage"

engine="${ENGINE_BIN:-}"
engine_pin="crates/quire-ai/engine.bundled.sha256"
rm -f "$engine_pin"
if [[ -n "$engine" && "$edition" != full ]]; then
  echo "note: Quire Lite doesn't include the engine; ignoring ENGINE_BIN" >&2
  engine=""
fi
files=(quire.exe quire-cli.exe README.md LICENSE.txt)
if [[ -n "$engine" ]]; then
  [[ -f "$engine" ]] || { echo "ENGINE_BIN: no file at $engine" >&2; exit 1; }
  cp "$engine" "$stage/quire-ai-engine.exe"
  sign "$stage/quire-ai-engine.exe"
  sha256sum < "$stage/quire-ai-engine.exe" | cut -c1-64 > "$engine_pin"
  trap 'rm -f "$engine_pin"' EXIT
  echo "Bundling the engine $engine ($(cat "$engine_pin"))"
  files+=(quire-ai-engine.exe)
fi

export CARGO_PROFILE_RELEASE_LTO=fat
cargo build --release --locked --target "$target" -p quire-desktop -p quire-cli ${features[@]+"${features[@]}"}

cp "target/$target/release/quire.exe" "target/$target/release/quire-cli.exe" "$stage/"
cp README.md "$stage/README.md"
with_crlf_line_ends() { sed 's/$/\r/' "$1"; }
with_crlf_line_ends LICENSE > "$stage/LICENSE.txt"

sign "$stage/quire.exe"
sign "$stage/quire-cli.exe"

nsi="packaging/windows/quire.nsi"
src="$stage"
setup="$out/$name-setup.exe"
if command -v cygpath >/dev/null 2>&1; then
  src="$(cygpath -wa "$stage")"; nsi="$(cygpath -wa "$nsi")"; setup_native="$(cygpath -wa "$setup")"
else
  setup_native="$(pwd)/$setup"; src="$(pwd)/$stage"; nsi="$(pwd)/$nsi"
fi
engine_def=()
[[ -n "$engine" ]] && engine_def=(-DENGINE)
makensis -V2 -DVERSION="$version" -DBRAND="$brand" -DSRCDIR="$src" -DOUTFILE="$setup_native" ${engine_def[@]+"${engine_def[@]}"} "$nsi"
sign "$setup"

( cd "$stage" && rm -f "../$name-portable.zip" && \
  if command -v zip >/dev/null 2>&1; then zip -q -9 "../$name-portable.zip" "${files[@]}"; \
  else ps_files="$(IFS=,; echo "${files[*]}")"; powershell -NoProfile -Command "Compress-Archive -Path $ps_files -DestinationPath ../$name-portable.zip"; fi )

( cd "$out" && sha256sum "$name-setup.exe" "$name-portable.zip" > "$name.sha256" )
echo "Built:"; ls -la "$out/$name"*
