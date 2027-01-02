#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: check-no-runtime-needed.sh <program.exe>...   fails when a program loads the Visual C++ runtime or the C runtime as a DLL"
}
if [ "${1:-}" = --help ]; then usage; exit 0; fi
if [ $# -eq 0 ]; then usage >&2; exit 2; fi

runtime_dll='(vcruntime[0-9]+(_[0-9]+)?|msvcp[0-9]+|api-ms-win-crt-[a-z0-9-]+|ucrtbase)\.dll'
failed=0
for program in "$@"; do
  if [ ! -r "$program" ]; then
    echo "::error::$program can't be read"
    failed=1
    continue
  fi
  if found="$(LC_ALL=C grep -aoiE "$runtime_dll" "$program" | sort -u | tr '\n' ' ')"; then
    echo "::error::$program loads $found(link it statically: +crt-static in .cargo/config.toml)"
    failed=1
  else
    echo "$program needs no runtime DLL."
  fi
done
exit "$failed"
