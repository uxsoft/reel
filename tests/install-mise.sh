#!/bin/bash
# Installs the mise version that the end-to-end tests use.
#
#   tests/install-mise.sh <folder>
#
# To test a newer mise, change the version and take the checksums from the release's SHASUMS256.txt.
set -euo pipefail

version=v2026.12.17
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) target=linux-x64 sum=ac8c8d3859655706a4c3961d36371f81f6fed945150c87162c17050894783db8 ;;
  Darwin-arm64) target=macos-arm64 sum=0beedeccef5323c789b13b4c814148f1ddef2f854a70fbaac8513ca513693335 ;;
  *) echo "::error::no mise for this system" >&2; exit 1 ;;
esac

mkdir -p "$1"
curl -fsSL --retry 4 -o "$1/mise" "https://github.com/jdx/mise/releases/download/$version/mise-$version-$target"
if command -v sha256sum >/dev/null; then
  echo "$sum  $1/mise" | sha256sum -c -
else
  echo "$sum  $1/mise" | shasum -a 256 -c -
fi
chmod +x "$1/mise"
