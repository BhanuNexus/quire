#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: check-size.sh <binary> full|lite|engine   fails when a stripped release binary is over its budget in MiB" >&2
}
if [ "${1:-}" = --help ]; then usage 2>&1; exit 0; fi
if [ $# -lt 2 ]; then usage; exit 2; fi

bin="$1"
edition="$2"
case "$edition" in
  full) budget=80 ;;
  lite) budget=51 ;;
  engine) budget=25 ;;
  *) echo "edition must be full, lite or engine" >&2; exit 2 ;;
esac
size=$(wc -c < "$bin")
bytes_per_mib=1048576
mib=$(( (size + bytes_per_mib - 1) / bytes_per_mib ))
echo "$bin: ${mib} MiB (budget ${budget} MiB, $edition)"
if [ "$mib" -gt "$budget" ]; then
  echo "::error::$bin is ${mib} MiB, over the ${budget} MiB budget for $edition"
  exit 1
fi
is_elf() { command -v readelf > /dev/null && readelf -h "$1" > /dev/null 2>&1; }
if is_elf "$bin" && readelf -S -W "$bin" | grep -q ' \.symtab '; then
  echo "::error::$bin has a symbol table; release binaries are stripped (strip = true; a [profile.release.package] override in Cargo.toml has to say it too)"
  exit 1
fi
