#!/usr/bin/env bash
set -euo pipefail

if [[ "${1:-}" == --help ]]; then
  cat <<'EOF'
usage: packaging/linux/package.sh                 the full edition, and the sync server on x86_64
       EDITION=lite packaging/linux/package.sh    Quire Lite

Builds dist/Quire-<version>-linux-* for this machine's architecture: a tar.xz, a .deb (needs
dpkg-deb) and an AppImage (needs APPIMAGETOOL and APPIMAGE_RUNTIME: fetch-appimagetool.sh).

ARCH=x86_64|aarch64              the same architecture said explicitly; nothing cross-compiles
ENGINE_BIN=<quire-ai-engine>     bundle this AI engine (the full edition only)
SOURCE_DATE_EPOCH=<seconds>      the archives' timestamps (default: the last commit's)
EOF
  exit 0
fi
cd "$(dirname "$0")/../.."

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
arch="${ARCH:-$(uname -m)}"
case "$arch" in
  x86_64) deb_arch="amd64" ;;
  aarch64 | arm64) arch="aarch64"; deb_arch="arm64" ;;
  *) echo "unsupported architecture $arch (x86_64 or aarch64)" >&2; exit 1 ;;
esac
target="$arch-unknown-linux-gnu"
edition="${EDITION:-full}"
case "$edition" in
  full) prefix="Quire"; pkg_name="quire"; other_pkg="quire-lite"; features=() ;;
  lite) prefix="Quire-Lite"; pkg_name="quire-lite"; other_pkg="quire"; features=(--no-default-features) ;;
  *) echo "EDITION must be full or lite" >&2; exit 1 ;;
esac
name="$prefix-$version-linux-$arch"
app_id="io.github.bhanunexus.Quire"
out="dist"
stage="$out/$name"
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || date +%s)}"
bin="target/$target/release"

engine="${ENGINE_BIN:-}"
engine_pin="crates/quire-ai/engine.bundled.sha256"
rm -f "$engine_pin"
if [[ -n "$engine" && "$edition" != full ]]; then
  echo "note: Quire Lite doesn't include the engine; ignoring ENGINE_BIN" >&2
  engine=""
fi
if [[ -n "$engine" ]]; then
  [[ -f "$engine" ]] || { echo "ENGINE_BIN: no file at $engine" >&2; exit 1; }
  sha256sum < "$engine" | cut -c1-64 > "$engine_pin"
  trap 'rm -f "$engine_pin"' EXIT
  echo "Bundling the engine $engine ($(cat "$engine_pin"))"
fi

export CARGO_PROFILE_RELEASE_LTO=fat
identical_code_folding="-C link-arg=-Wl,--icf=all"
if [[ "$arch" == x86_64 ]]; then
  export RUSTFLAGS="${RUSTFLAGS:-} $identical_code_folding"
fi
cargo build --release --locked --target "$target" -p quire-desktop ${features[@]+"${features[@]}"}
[[ "$edition" == full && "$arch" == x86_64 ]] && cargo build --release --locked --target "$target" -p quire-sync-server
mkdir -p "$out"

rm -rf "$stage" && mkdir -p "$stage"
install -m 755 "$bin/quire" "$stage/"
ln -s quire "$stage/quire-cli"
[[ -n "$engine" ]] && install -m 755 "$engine" "$stage/quire-ai-engine"
install -m 644 packaging/linux/quire.desktop "$stage/"
install -m 644 packaging/icons/quire-256.png "$stage/quire.png"
install -m 755 packaging/linux/install.sh "$stage/"
install -m 644 README.md LICENSE "$stage/"
tar --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner \
  -C "$out" -cf - "$name" | xz -9e -T1 > "$out/$name.tar.xz"
rm -rf "$stage"

server="quire-sync-server-$version-linux-x86_64"
build_server=false
[[ "$edition" == full && "$arch" == x86_64 ]] && build_server=true
if [[ "$build_server" == true ]]; then
  sstage="$out/$server"
  rm -rf "$sstage" && mkdir -p "$sstage"
  install -m 755 "$bin/quire-sync-server" "$sstage/"
  install -m 644 docs/self-hosting.md "$sstage/README.md"
  install -m 644 LICENSE "$sstage/"
  tar --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner \
    -C "$out" -cf - "$server" | gzip -9n > "$out/$server.tar.gz"
  rm -rf "$sstage"
fi

metainfo="$out/$app_id.metainfo.xml"
python3 -I packaging/linux/render-metainfo.py "$version" > "$metainfo"
trap 'rm -f "$metainfo" "$engine_pin"' EXIT

install_system_wide_layout() {
  local root="$1"
  install -Dm 755 "$bin/quire" "$root/usr/bin/quire"
  ln -s quire "$root/usr/bin/quire-cli"
  if [[ -n "$engine" ]]; then install -Dm 755 "$engine" "$root/usr/bin/quire-ai-engine"; fi
  sed 's/^Icon=quire$/Icon='"$app_id"'/' packaging/linux/quire.desktop \
    | install -Dm 644 /dev/stdin "$root/usr/share/applications/$app_id.desktop"
  install -Dm 644 packaging/icons/quire-256.png "$root/usr/share/icons/hicolor/256x256/apps/$app_id.png"
  install -Dm 644 "$metainfo" "$root/usr/share/metainfo/$app_id.metainfo.xml"
}

if command -v dpkg-deb > /dev/null; then
  deb="$prefix-$version-linux-$deb_arch.deb"
  pkg="$out/deb-root"
  rm -rf "$pkg" && mkdir -p "$pkg/DEBIAN"
  install_system_wide_layout "$pkg"
  install -Dm 644 LICENSE "$pkg/usr/share/doc/$pkg_name/copyright"
  size_kb="$(du -sk --exclude=DEBIAN "$pkg" | cut -f1)"
  voice_notes_library=""
  [[ "$edition" == full ]] && voice_notes_library=", libasound2t64 | libasound2"
  cat > "$pkg/DEBIAN/control" <<EOF
Package: $pkg_name
Version: ${version//-/\~}
Conflicts: $other_pkg
Replaces: $other_pkg
Provides: quire-editor
Architecture: $deb_arch
Maintainer: The Quire contributors <https://github.com/BhanuNexus/quire/issues>
Installed-Size: $size_kb
Depends: libc6 (>= 2.35), libgcc-s1, libgl1 | libegl1, libxkbcommon0, libwayland-client0 | libx11-6$voice_notes_library
Recommends: libegl1, libwayland-egl1, libx11-xcb1, libxcursor1, libxi6, libxrender1, libxkbcommon-x11-0, libdbus-1-3
Section: editors
Priority: optional
Homepage: https://github.com/BhanuNexus/quire
Description: Fast, local-first Markdown notes$([[ "$edition" == lite ]] && echo " (Lite edition)")
 Quire is a notepad for plain Markdown files in a folder you choose. It
 styles notes as you type, saves automatically and links them like a wiki,
 with backlinks, related notes and search by words and by meaning.
 Nothing leaves your computer unless you turn on an AI provider.
EOF
  find "$pkg" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
  dpkg-deb --root-owner-group -Zxz -z9 -Sextreme --build "$pkg" "$out/$deb" > /dev/null
  rm -rf "$pkg"
fi

if [[ -n "${APPIMAGETOOL:-}" && -n "${APPIMAGE_RUNTIME:-}" ]]; then
  appimage="$name.AppImage"
  appdir="$out/Quire.AppDir"
  rm -rf "$appdir" && mkdir -p "$appdir"
  install_system_wide_layout "$appdir"
  cp "$appdir/usr/share/applications/$app_id.desktop" "$appdir/$app_id.desktop"
  cp packaging/icons/quire-256.png "$appdir/$app_id.png"
  cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
web_clipper_call="${1:-} ${2:-}"
case "$web_clipper_call" in
  chrome-extension://*) exec "$HERE/usr/bin/quire-cli" "$@" ;;
  */io.github.bhanunexus.quire.json\ *) exec "$HERE/usr/bin/quire-cli" "$@" ;;
esac
case "$(basename "${ARGV0:-quire}")" in
  quire-cli*) exec "$HERE/usr/bin/quire-cli" "$@" ;;
  *) exec "$HERE/usr/bin/quire" "$@" ;;
esac
EOF
  chmod 755 "$appdir/AppRun"
  ARCH="$arch" APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGETOOL" --no-appstream --comp zstd \
    --mksquashfs-opt -b --mksquashfs-opt 1M --mksquashfs-opt -Xcompression-level --mksquashfs-opt 22 --runtime-file "$APPIMAGE_RUNTIME" \
    "$appdir" "$out/$appimage" > /dev/null
  rm -rf "$appdir"
fi

if [[ "$build_server" == true ]]; then
  ( cd "$out" && sha256sum "$prefix-$version"-linux-"$arch"* "$prefix-$version"-linux-"$deb_arch".deb "$server.tar.gz" > "$name.sha256" )
else
  ( cd "$out" && sha256sum "$prefix-$version"-linux-"$arch"* "$prefix-$version"-linux-"$deb_arch".deb > "$name.sha256" )
fi
echo "Built:"; ls -la "$out/$prefix-$version"-linux-*
