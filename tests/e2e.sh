#!/bin/bash
# End-to-end test of mise, the registry and reel together, on Linux and macOS.
#
#   tests/e2e.sh fixture <folder with the reel program to test>
#   tests/e2e.sh live
#
# "fixture" uses the registry in tests/fixtures/registry, so its result doesn't depend on what
# reel-registry approves today. The apps themselves are downloaded from GitHub. "live" follows the
# README with the real reel-registry and the released reel.
#
# It changes the mise config, the launchers and ~/Applications in $HOME, so it runs only on CI. To
# run it on Linux, use an empty home folder: see "End-to-end tests" in the README.
# macOS has bash 3.2, so newer features of bash don't work here.
set -euo pipefail

[ "${CI:-}" = true ] || { echo "this script is for CI, see the comment at its top" >&2; exit 1; }

repo=$(cd "$(dirname "$0")/.." && pwd)
mode="${1:-}"
os=$(uname -s)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Settings of the caller must not change the result. The token is only for GitHub's rate limit.
for name in $(env | awk -F= '/^(MISE|XDG|REEL)_[A-Z0-9_]*=/ { print $1 }'); do unset "$name"; done
export MISE_YES=1

config="$HOME/.config/mise/config.toml"
installs="$HOME/.local/share/mise/installs"
applications="$HOME/.local/share/applications"
icons="$HOME/.local/share/icons/hicolor"
apps="$HOME/Applications"

say() { echo "== $1"; }
fail() { echo "::error::$1"; exit 1; }
contains() { grep -qF -- "$2" <<<"$1"; }

# --- the config -------------------------------------------------------------------------------

# Adds a line to [tools], the way a user edits the file.
add_tool() {
  grep -qx '\[tools\]' "$config" || printf '\n[tools]\n' >>"$config"
  awk -v line="\"$1\" = \"$2\"" '{ print } $0 == "[tools]" { print line }' "$config" >"$work/config"
  cat "$work/config" >"$config"
}

remove_tool() {
  grep -qF "\"$1\" =" "$config" || fail "$1 isn't in the config"
  grep -vF "\"$1\" =" "$config" >"$work/config"
  cat "$work/config" >"$config"
}

# --- files that reel must leave alone ---------------------------------------------------------

place_unrelated() {
  mkdir -p "$applications" "$icons/scalable/apps" "$icons/256x256/apps" "$apps/Unrelated.app/Contents"
  printf '[Desktop Entry]\nType=Application\nName=Unrelated\nExec=true\n' >"$applications/unrelated.desktop"
  echo '<svg/>' >"$icons/scalable/apps/unrelated.svg"
  echo png >"$icons/256x256/apps/unrelated.png"
  echo plist >"$apps/Unrelated.app/Contents/Info.plist"
  unrelated >"$work/unrelated"
}

# Content, size and modification time of each file.
unrelated() {
  local file
  for file in "$applications/unrelated.desktop" "$icons/scalable/apps/unrelated.svg" \
    "$icons/256x256/apps/unrelated.png" "$apps/Unrelated.app/Contents/Info.plist"; do
    cksum "$file"
    if [ "$os" = Darwin ]; then stat -f %m "$file"; else stat -c %Y "$file"; fi
  done
}

check_unrelated() {
  unrelated >"$work/unrelated.now" || fail "an unrelated file is gone"
  cmp "$work/unrelated" "$work/unrelated.now" || fail "an unrelated file was changed"
}

# --- what reel placed -------------------------------------------------------------------------

desktop_id() {
  case "$1" in
    claude-desktop) echo com.anthropic.Claude ;;
    girard) echo dev.uxsoft.Girard ;;
    *) echo "$1" ;;
  esac
}

bundle() {
  case "$1" in
    claude-desktop) echo "$apps/Claude.app" ;;
    disktree) echo "$apps/disktree.app" ;;
    girard) echo "$apps/Girard.app" ;;
    steam-in-rust) echo "$apps/SteamInRust.app" ;;
  esac
}

# check_app <short name> <version>: it is integrated, and everything belongs to that version.
check_app() {
  local name="$1" version="$2" dir="$installs/aqua-$1/$2" managed
  [ -d "$dir" ] || fail "mise didn't install $name $version"
  managed=$(reel list) || fail "reel list failed"
  awk -v tool="aqua:$name" -v version="$version" \
    '$1 == tool && $2 == version { found = 1 } END { exit !found }' <<<"$managed" || fail "reel list lacks $name $version"

  if [ "$os" = Darwin ]; then
    local app
    app=$(bundle "$name")
    [ -d "$app" ] || fail "$app is missing"
    codesign --verify --deep --strict "$app" || fail "the signature of $app is invalid"
    local original
    original=$(find "$dir" -type d -name "$(basename "$app")" | head -n1)
    cmp "$original/Contents/Info.plist" "$app/Contents/Info.plist" || fail "$app isn't mise's copy of $version"
    return
  fi

  local id entry line program icon
  id=$(desktop_id "$name")
  entry="$applications/$id.desktop"
  [ -f "$entry" ] || fail "$entry is missing"
  # Ubuntu 22.04's validator is older than SingleMainWindow and calls it an error.
  mkdir -p "$HOME/validate"
  grep -v '^SingleMainWindow=' "$entry" >"$HOME/validate/$id.desktop"
  desktop-file-validate "$HOME/validate/$id.desktop" || fail "$entry is invalid"
  grep -qx "X-Reel-Version=$version" "$entry" || fail "$entry isn't for $version"
  while IFS= read -r line; do
    program=$(sed -E 's/^(Try)?Exec=//; s/^"([^"]*)".*/\1/; s/ .*//' <<<"$line")
    case "$program" in
      "$dir"/*) [ -x "$program" ] || fail "$program can't be run" ;;
      *) fail "$entry starts $program, which isn't in $dir" ;;
    esac
  done < <(grep -E '^(Try)?Exec=' "$entry")
  icon=$(sed -n 's/^Icon=//p' "$entry" | head -n1)
  [ -n "$icon" ] || fail "$entry has no icon"
  [ -n "$(find "$icons" -path "*/apps/$icon.*" -type f -size +0)" ] || fail "the icon $icon isn't in $icons"
}

# Nothing of the app is left, neither files nor records.
check_gone() {
  local name="$1" id left managed
  managed=$(reel list) || fail "reel list failed"
  if contains "$managed" "aqua:$name "; then fail "reel still manages $name: $managed"; fi
  if [ "$os" = Darwin ]; then
    [ ! -e "$(bundle "$name")" ] || fail "$(bundle "$name") is still there"
    return
  fi
  id=$(desktop_id "$name")
  left=$(find "$applications" "$icons" \( -name "$id*" -o -name "$name*" \) ! -name "*.cache")
  [ -z "$left" ] || fail "left over from $name: $left"
}

check_on_path() {
  local name="$1" found
  found=$(eval "$(mise env -s bash)" && command -v "$name") || fail "$name isn't on PATH"
  case "$found" in
    "$installs"/*) ;;
    *) fail "PATH has another $name: $found" ;;
  esac
}

# --- the tests --------------------------------------------------------------------------------

use_registry() {
  export REEL_REGISTRY="$1" MISE_AQUA_REGISTRIES="file://$1"
}

fixture() {
  local built="$1" after="$repo/tests/fixtures/registry" before="$work/before" output
  # The same registry before it approved disktree 0.11.0.
  cp -R "$after" "$before"
  sed 's/Version in \["v0.10.1", "v0.11.0"\]/Version in ["v0.10.1"]/' "$after/registry.yaml" >"$before/registry.yaml"
  if cmp -s "$before/registry.yaml" "$after/registry.yaml"; then fail "disktree's allow-list has changed"; fi
  use_registry "$before"

  say "bootstrap with the released reel"
  mise use -g aqua:reel@0.1.0
  (
    eval "$(mise env -s bash)"
    [ "$(reel --version)" = "reel 0.1.0" ] || fail "the released reel doesn't run"
    reel setup
  )
  # From here on, the hooks have to run the reel under test.
  remove_tool aqua:reel
  mise prune
  [ ! -e "$installs/aqua-reel/0.1.0" ] || fail "mise prune kept reel"
  export PATH="$built:$PATH"
  [ "$(command -v reel)" = "$built/reel" ] || fail "$built has no reel"
  reel setup
  [ "$(mise settings get aqua.registry_cache_ttl)" = 1h ] || fail "reel setup didn't set the cache time"
  check_unrelated

  say "install the three apps"
  add_tool aqua:disktree latest
  add_tool aqua:girard 0.1.66
  add_tool aqua:steam-in-rust 0.24.1
  mise install
  check_app disktree 0.10.1
  check_app girard 0.1.66
  check_app steam-in-rust 0.24.1
  check_on_path disktree
  check_on_path girard
  check_on_path steam-in-rust
  check_unrelated
  reel doctor || fail "reel doctor found an error"

  say "upgrade"
  use_registry "$after"
  mise upgrade
  check_app disktree 0.11.0
  # mise keeps the old version for a day, unless it is told to prune.
  mise prune
  [ ! -e "$installs/aqua-disktree/0.10.1" ] || fail "mise prune kept the old version"
  check_app disktree 0.11.0
  check_app girard 0.1.66
  check_app steam-in-rust 0.24.1
  check_unrelated

  say "a version that isn't approved"
  if output=$(mise install aqua:disktree@0.9.1 2>&1); then fail "mise installed an unscanned version"; fi
  echo "$output"
  contains "$output" "has not been scanned by reel-registry yet" || fail "the message of the allow-list is missing"
  [ ! -e "$installs/aqua-disktree/0.9.1" ] || fail "the unscanned version was installed"
  check_app disktree 0.11.0

  say "one app under two names"
  add_tool aqua:tobi/disktree 0.11.0
  mise install
  [ -d "$installs/aqua-tobi-disktree/0.11.0" ] || fail "mise didn't install the long name"
  check_app disktree 0.11.0
  if [ "$os" = Linux ]; then
    [ "$(grep -lx 'X-Reel-Managed=tobi/disktree' "$applications"/*.desktop | wc -l)" -eq 1 ] || fail "disktree has two launchers"
  else
    [ "$(find "$apps" -maxdepth 1 -iname '*disktree*' | wc -l)" -eq 1 ] || fail "disktree is there twice"
  fi
  output=$(reel list) || fail "reel list failed"
  if contains "$output" aqua:tobi/disktree; then fail "reel integrated the long name too"; fi
  output=$(reel doctor) || fail "reel doctor found an error"
  echo "$output"
  contains "$output" "tobi/disktree is configured as aqua:disktree and aqua:tobi/disktree" || fail "reel doctor doesn't warn"
  check_unrelated

  say "an app from a .deb, or a zip on macOS"
  add_tool aqua:claude-desktop 20.3155.1
  mise install
  check_app claude-desktop 20.3155.1
  check_on_path claude-desktop
  output=$(eval "$(mise env -s bash)" && command -v claude || true)
  case "$output" in "$installs"/*claude-desktop*) fail "claude starts the desktop app: $output" ;; esac
  if [ "$os" = Linux ]; then
    [ -L "$installs/aqua-claude-desktop/20.3155.1/claude-desktop" ] || fail "the .deb wasn't replaced by a link"
  else
    grep -q "^exec '.*/Claude.app/Contents/MacOS/Claude'" "$installs/aqua-claude-desktop/20.3155.1/bin/claude-desktop" || fail "the command isn't reel's script"
  fi
  remove_tool aqua:claude-desktop
  mise prune
  [ ! -e "$installs/aqua-claude-desktop/20.3155.1" ] || fail "mise prune kept claude-desktop"
  check_gone claude-desktop
  check_app disktree 0.11.0
  check_unrelated

  # Only the postuninstall hook can clean up here, so this also tests that mise runs it.
  say "remove"
  remove_tool aqua:disktree
  remove_tool aqua:tobi/disktree
  mise prune
  [ -z "$(find "$installs" -path '*disktree/0*' -maxdepth 2)" ] || fail "mise prune kept disktree"
  check_gone disktree
  check_app girard 0.1.66
  check_app steam-in-rust 0.24.1
  check_unrelated

  say "without reel-registry"
  if output=$(env -u MISE_AQUA_REGISTRIES MISE_CONFIG_DIR="$work/none/config" MISE_DATA_DIR="$work/none/data" \
    MISE_CACHE_DIR="$work/none/cache" MISE_STATE_DIR="$work/none/state" mise install aqua:disktree 2>&1); then
    fail "mise found aqua:disktree without reel-registry"
  fi
  echo "$output"
  contains "$output" "no aqua-registry found for disktree" || fail "it failed for another reason"
}

live() {
  local version
  # Otherwise mise hides a release of reel that is less than a day old.
  export MISE_MINIMUM_RELEASE_AGE=0s
  say "install reel as the README says"
  mise settings add aqua.registries https://github.com/uxsoft/reel-registry
  mise use -g aqua:reel
  eval "$(mise env -s bash)"
  reel setup
  reel doctor || fail "reel doctor found an error"

  say "install and remove an app"
  mise use -g aqua:disktree
  version=$(mise current aqua:disktree)
  check_app disktree "$version"
  check_unrelated
  remove_tool aqua:disktree
  mise prune aqua:disktree
  check_gone disktree
  check_unrelated
}

mkdir -p "$HOME"
cd "$HOME"
[ ! -e "$config" ] || fail "there is already a mise config in $HOME"
case "$mode" in
  fixture)
    built=$(cd "$repo" && cd "$2" && pwd)
    place_unrelated
    fixture "$built"
    ;;
  live)
    place_unrelated
    live
    ;;
  *) echo "usage: $0 fixture <folder>|live" >&2; exit 2 ;;
esac
say ok
