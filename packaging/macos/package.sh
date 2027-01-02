#!/usr/bin/env bash
set -euo pipefail

if [[ "${1:-}" == --help ]]; then
  cat <<'EOF'
usage: packaging/macos/package.sh                 the full edition, for this Mac's chip
       EDITION=lite packaging/macos/package.sh    Quire Lite

Builds dist/Quire-<version>-macos-apple-silicon.dmg or -macos-intel.dmg, with the app in the folder of that
name beside it. Runs on macOS.

ARCH=arm64|x86_64                 the chip to build for: either Mac can build both
ENGINE_BIN=<quire-ai-engine>      bundle this AI engine, built for the same chip (the full edition only)
MACOS_SIGNING_IDENTITY            e.g. "Developer ID Application: Your Name (TEAMID)"; ad-hoc signed without it
APPLE_ID, APPLE_TEAM_ID, APPLE_APP_PASSWORD    notarize too (an app-specific password)
EOF
  exit 0
fi
cd "$(dirname "$0")/../.."

[[ "$(uname)" == "Darwin" ]] || { echo "macOS packaging needs macOS (codesign, hdiutil)"; exit 1; }

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
export MACOSX_DEPLOYMENT_TARGET=11.0
arch="${ARCH:-$(uname -m)}"
case "$arch" in
  arm64) target="aarch64-apple-darwin"; chip="apple-silicon" ;;
  x86_64) target="x86_64-apple-darwin"; chip="intel" ;;
  *) echo "unsupported architecture $arch (arm64 or x86_64)" >&2; exit 1 ;;
esac
out="dist"
edition="${EDITION:-full}"
case "$edition" in
  full) prefix="Quire"; volume="Quire $version"; features=() ;;
  lite) prefix="Quire-Lite"; volume="Quire Lite $version"; features=(--no-default-features) ;;
  *) echo "EDITION must be full or lite" >&2; exit 1 ;;
esac
name="$prefix-$version-macos-$chip"
app="$out/$name/Quire.app"
mkdir -p "$out"

identity="${MACOS_SIGNING_IDENTITY:--}"
sign_flags=(--force --timestamp --options runtime --sign "$identity")
[[ "$identity" == "-" ]] && sign_flags=(--force --sign -)

engine="${ENGINE_BIN:-}"
engine_pin="crates/quire-ai/engine.bundled.sha256"
signed_engine="$out/quire-ai-engine.signed"
rm -f "$engine_pin" "$signed_engine"
if [[ -n "$engine" && "$edition" != full ]]; then
  echo "note: Quire Lite doesn't include the engine; ignoring ENGINE_BIN" >&2
  engine=""
fi
if [[ -n "$engine" ]]; then
  [[ -f "$engine" ]] || { echo "ENGINE_BIN: no file at $engine" >&2; exit 1; }
  lipo "$engine" -verify_arch "$arch" || { echo "ENGINE_BIN is not built for $arch" >&2; exit 1; }
  cp "$engine" "$signed_engine"
  chmod 755 "$signed_engine"
  codesign "${sign_flags[@]}" --identifier dev.quire.ai-engine "$signed_engine"
  shasum -a 256 "$signed_engine" | cut -d' ' -f1 > "$engine_pin"
  trap 'rm -f "$engine_pin" "$signed_engine"' EXIT
  echo "Bundling the engine $engine ($(cat "$engine_pin"))"
fi

cargo build --release --locked --target "$target" -p quire-desktop ${features[@]+"${features[@]}"}

rm -rf "$app" && mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "target/$target/release/quire" "$app/Contents/MacOS/quire"
ln -s quire "$app/Contents/MacOS/quire-cli"
cp packaging/icons/quire.icns "$app/Contents/Resources/quire.icns"
cp LICENSE "$app/Contents/Resources/LICENSE"
sed "s/@VERSION@/$version/g" packaging/macos/Info.plist > "$app/Contents/Info.plist"
printf 'APPL????' > "$app/Contents/PkgInfo"
plutil -lint "$app/Contents/Info.plist"
[[ -n "$engine" ]] && cp -p "$signed_engine" "$app/Contents/MacOS/quire-ai-engine"

codesign "${sign_flags[@]}" "$app"
codesign --verify --deep --strict --verbose=2 "$app"
if [[ -n "$engine" ]]; then
  [[ "$(shasum -a 256 "$app/Contents/MacOS/quire-ai-engine" | cut -d' ' -f1)" == "$(cat "$engine_pin")" ]] \
    || { echo "the bundled engine changed after it was pinned" >&2; exit 1; }
fi

dmg="$out/$name.dmg"
staging="$(mktemp -d)"
cp -R "$app" "$staging/"
ln -s /Applications "$staging/Applications"
rm -f "$dmg"
free_space_mib=64
volume_mib=$(( $(du -sAm "$staging" | cut -f1) + free_space_mib ))
made=""
for attempt in 1 2 3 4 5; do
  if hdiutil create -volname "$volume" -srcfolder "$staging" -size "${volume_mib}m" -ov -format ULMO "$dmg"; then
    made=1
    break
  fi
  echo "hdiutil create failed (attempt $attempt of 5); retrying in $((attempt * 5)) s" >&2
  sleep $((attempt * 5))
done
[[ -n "$made" ]] || { echo "hdiutil create failed 5 times" >&2; df -h "$out" "$staging" >&2; exit 1; }
rm -rf "$staging"
[[ "$identity" != "-" ]] && codesign --force --timestamp --sign "$identity" "$dmg"

if [[ "$identity" != "-" && -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" ]]; then
  xcrun notarytool submit "$dmg" --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" \
    --password "$APPLE_APP_PASSWORD" --wait
  xcrun stapler staple "$dmg"
  spctl --assess --type open --context context:primary-signature --verbose "$dmg" || true
else
  echo "note: not notarized (set MACOS_SIGNING_IDENTITY, APPLE_ID, APPLE_TEAM_ID, APPLE_APP_PASSWORD)"
fi

( cd "$out" && shasum -a 256 "$name.dmg" > "$name.sha256" )
echo "Built:"; ls -la "$dmg"
