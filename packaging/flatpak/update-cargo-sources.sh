#!/usr/bin/env bash
set -euo pipefail
if [ "${1:-}" = --help ]; then
  echo "usage: update-cargo-sources.sh [out-file]   writes the crates of Cargo.lock as offline flatpak-builder sources"
  echo "out-file defaults to packaging/flatpak/cargo-sources.json. Needs python3 with venv, and GitHub and PyPI."
  exit 0
fi
root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${1:-$root/packaging/flatpak/cargo-sources.json}"
generator_commit="9d86d336a39b9af38b86f114b6ce5820fe260f91"
generator_sha256="0a2db6be87d75910facef28ab46d4d6460802e8419ab850d0caa6a364d26b380"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
curl -sSfL --retry 3 -o "$tmp/flatpak-cargo-generator.py" \
  "https://raw.githubusercontent.com/flatpak/flatpak-builder-tools/$generator_commit/cargo/flatpak-cargo-generator.py"
echo "$generator_sha256  $tmp/flatpak-cargo-generator.py" | sha256sum -c --quiet -
python3 -m venv "$tmp/venv"
"$tmp/venv/bin/pip" install --quiet --disable-pip-version-check --require-hashes --only-binary=:all: \
  -r "$root/packaging/flatpak/requirements.txt"
"$tmp/venv/bin/python" -I "$tmp/flatpak-cargo-generator.py" "$root/Cargo.lock" -o "$out"
echo "wrote $out ($(grep -o '"type": "archive"' "$out" | wc -l) crates)"
