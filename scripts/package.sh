#!/usr/bin/env bash
# Packs target/release/reel for a release (release.yml).
#
#   scripts/package.sh <target triple> <output folder>
#
# On a tag (GITHUB_REF_TYPE=tag), the tag must be "v" plus the version in Cargo.toml.
# mise and reel-registry's recipe rely on the archive's name and layout.
set -euo pipefail
cd "$(dirname "$0")/.."

target="$1" out="$2"
program=target/release/reel

fail() { echo "::error::$1" >&2; exit 1; }

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n1)
[ -n "$version" ] || fail "Cargo.toml has no version"
if [ "${GITHUB_REF_TYPE:-}" = tag ] && [ "$GITHUB_REF_NAME" != "v$version" ]; then
  fail "the tag is $GITHUB_REF_NAME, but Cargo.toml has version $version"
fi

printed=$("$program" --version)
[ "$printed" = "reel $version" ] || fail "reel --version prints '$printed' instead of 'reel $version'"
if [ "$(uname -s)" = Darwin ]; then
  # Apple silicon refuses to run programs without a valid signature. The linker signs ad hoc.
  codesign --verify "$program" || fail "the program's signature is invalid"
fi

name="reel-$version-$target"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/$name"
cp "$program" README.md LICENSE "$work/$name/"
mkdir -p "$out"
# Without COPYFILE_DISABLE, macOS may add ._ files.
COPYFILE_DISABLE=1 tar -C "$work" -czf "$out/$name.tar.gz" "$name"
tar -tzf "$out/$name.tar.gz"
