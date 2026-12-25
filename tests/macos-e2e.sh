#!/bin/bash
# Installs disktree from the real reel-registry, starts it, and removes it again. Needs mise and
# reel on PATH. It changes the mise config and ~/Applications of whoever runs it, because
# Spotlight only indexes a real home folder. So it runs only on CI.
set -euo pipefail

[ "${CI:-}" = true ] || { echo "this script is for CI, see the comment at its top" >&2; exit 1; }

APP="$HOME/Applications/disktree.app"
ID=io.github.tobi.disktree
OTHER="$HOME/Applications/Unrelated.app"

fail() { echo "::error::$1"; exit 1; }

# Tries a command once a second.
wait_for() {
  local seconds="$1"
  shift
  for _ in $(seq "$seconds"); do
    if "$@"; then return; fi
    sleep 1
  done
  return 1
}

find_app() { mdfind "kMDItemCFBundleIdentifier == '$ID'" 2>/dev/null; }
indexed() { find_app | grep -qxF "$APP"; }
# If Spotlight can't be asked, that doesn't mean that the app is gone.
not_indexed() {
  local found
  found=$(find_app) || return 1
  ! grep -qxF "$APP" <<<"$found"
}
running() { pgrep -f "^$APP/Contents/MacOS/" >/dev/null; }

cd "$HOME"
export MISE_YES=1
mkdir -p "$OTHER/Contents"

echo "== install"
reel setup
mise use -g aqua:disktree
[ -d "$APP" ] || fail "the postinstall hook placed no app"
reel desktop sync
codesign --verify --deep --strict "$APP" || fail "the signature is invalid"

echo "== Spotlight"
mdutil -s /
# A fresh runner is still indexing itself, so this can take a minute.
wait_for 180 indexed || fail "Spotlight doesn't find the app"

echo "== start"
open -b "$ID"
wait_for 20 running || fail "the app doesn't run"
sleep 3
running || fail "the app quit"
pkill -f "^$APP/Contents/MacOS/"

echo "== remove"
config="$HOME/.config/mise/config.toml"
grep -v '^"aqua:disktree"' "$config" > "$config.new"
mv "$config.new" "$config"
mise prune
[ ! -e "$APP" ] || fail "the app is still there after mise prune"
[ -d "$OTHER/Contents" ] || fail "an unrelated app is gone"
wait_for 180 not_indexed || fail "Spotlight still finds the app"
echo "== ok"
