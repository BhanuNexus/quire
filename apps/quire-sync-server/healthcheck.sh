#!/bin/bash
set -euo pipefail
addr="${QUIRE_SYNC_ADDR:-127.0.0.1:8787}"
host="${addr%:*}"
port="${addr##*:}"
host="${host#[}"
host="${host%]}"
case "$host" in ''|0.0.0.0|::) host=127.0.0.1 ;; esac
exec 3<> "/dev/tcp/$host/$port"
printf 'GET /health HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n' >&3
health_answer="$(cat <&3)"
case "$health_answer" in
  "HTTP/1.1 200"*|"HTTP/1.0 200"*) ;;
  *) echo "unexpected answer: ${health_answer%%$'\r'*}" >&2; exit 1 ;;
esac
[ "${health_answer##*$'\n'}" = ok ]
