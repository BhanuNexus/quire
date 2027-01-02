#!/usr/bin/env sh
set -eu
if [ "${1:-}" = "--help" ]; then
  echo "usage: ./install.sh [--uninstall]   installs Quire for the current user (no root): ~/.local/bin, menu entry, icon"
  exit 0
fi
here="$(cd "$(dirname "$0")" && pwd)"
bin="${XDG_BIN_HOME:-$HOME/.local/bin}"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
if [ "${1:-}" = "--uninstall" ]; then
  [ -x "$bin/quire-cli" ] && "$bin/quire-cli" clipper off >/dev/null 2>&1 || true
  rm -f "$bin/quire" "$bin/quire-cli" "$bin/quire-ai-engine" "$data/applications/quire.desktop" "$data/icons/hicolor/256x256/apps/quire.png"
  echo "Quire removed. Your notes were not touched."
  exit 0
fi
mkdir -p "$bin" "$data/applications" "$data/icons/hicolor/256x256/apps"
install -m 755 "$here/quire" "$bin/"
ln -sf quire "$bin/quire-cli"
is_full_edition() { [ -f "$here/quire-ai-engine" ]; }
if is_full_edition; then
  install -m 755 "$here/quire-ai-engine" "$bin/"
else
  rm -f "$bin/quire-ai-engine"
fi
install -m 644 "$here/quire.desktop" "$data/applications/quire.desktop"
install -m 644 "$here/quire.png" "$data/icons/hicolor/256x256/apps/quire.png"
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$data/applications" || true
fi
echo "Installed to $bin. Start Quire from your app menu, or run: quire"
case ":$PATH:" in *":$bin:"*) ;; *) echo "Note: add $bin to your PATH to run quire from a terminal." ;; esac
