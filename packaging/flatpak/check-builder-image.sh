#!/usr/bin/env bash
set -euo pipefail
if [ "${1:-}" = --help ]; then
  echo "usage: check-builder-image.sh [github-output-file]   fails unless builder-image.ref still resolves to the digest in"
  echo "builder-image.digest; appends digest=<resolved> to the file. Needs docker buildx."
  exit 0
fi
here="$(cd "$(dirname "$0")" && pwd)"
image="$(tr -d '[:space:]' < "$here/builder-image.ref")"
want="$(tr -d '[:space:]' < "$here/builder-image.digest")"
got="$(docker buildx imagetools inspect "$image" | sed -n 's/^Digest: *//p' | sed -n 1p)"
if ! printf '%s' "$got" | grep -Eq '^sha256:[0-9a-f]{64}$'; then
  echo "::error::Couldn't resolve a digest for $image (got: $got)" >&2
  exit 1
fi
if ! printf '%s' "$want" | grep -Eq '^sha256:[0-9a-f]{64}$'; then
  echo "::error::packaging/flatpak/builder-image.digest does not hold a digest (got: $want). To record: echo $got > packaging/flatpak/builder-image.digest" >&2
  exit 1
fi
echo "Resolved: $image = $got"
echo "Recorded: $want"
[ -z "${1:-}" ] || echo "digest=$got" >> "$1"
if [ "$got" != "$want" ]; then
  echo "::error::The builder image is $got, not the recorded $want. Check that the tag is the one flathub-infra/actions-images built, then record it: echo $got > packaging/flatpak/builder-image.digest" >&2
  exit 1
fi
echo "The builder image is the recorded one."
