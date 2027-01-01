# Desktop test by hand

CI has no desktop session, so `e2e.yml` only checks the files that reel places. This checklist covers the rest: apps show
up in the launcher with their icons, start, and disappear after removal. Run it on COSMIC (Pop!_OS), and on GNOME or KDE.

It uses your real home folder, a download of about 240 MB, and one new login on some systems. mise and a terminal are enough.

## 1. Before

```sh
ls -d ~/.local/share/icons/hicolor                # does it exist? Note the answer.
ls {~/.local/share,/usr/share,/usr/local/share}/applications/ 2>/dev/null | grep -iE 'disktree|girard|steam-in-rust|bambu|ghostty'
mise --version
cp ~/.config/mise/config.toml ~/mise-config-backup.toml     # skip if you have none yet
```

If the second command finds a launcher in `~/.local/share/applications`, that app is already installed another way. reel
never overwrites a launcher it didn't create, so it prints a warning and the old one stays. Leave that app out below. If the
launcher is in another folder, reel's own one takes its place in the menu until step 5.

## 2. Install

```sh
mise settings add aqua.registries https://github.com/uxsoft/reel-registry
mise use -g aqua:reel@0.1.0
mise exec aqua:reel@0.1.0 -- reel setup
mise use -g aqua:disktree aqua:girard aqua:steam-in-rust
```

The last command should print `reel: wrote …` for each app. If `hicolor` didn't exist before, reel says that icons need a new
login on COSMIC.

## 3. Check

For **disktree**, **Girard** and **Steam in Rust**:

1. Search for it in the launcher (COSMIC: Super key, GNOME: Activities, KDE: application menu). Is it there, with its icon?
2. Start it from there. Does its window open?
3. COSMIC only: is it in the app library with its icon, and does the running app have its icon in the dock?

Then close all three.

### Claude and Codex

They are large: about 730 MB to download and 2.3 GB on the disk. They need reel 0.2.0.

```sh
mise use -g aqua:claude-desktop aqua:codex-desktop
```

1. Are **Claude** and **ChatGPT** in the launcher with their icons, and do their windows open?
2. Claude: does signing in come back from the browser to the app? That tests the `claude://` links.
3. Do `claude` and `codex` in a terminal still start the command-line programs, if you have them?

To remove them, close them, delete their lines from the config, and run `mise prune aqua:claude-desktop aqua:codex-desktop`.

### Bambu Studio

Only once the app is in reel-registry: `mise ls-remote aqua:bambu-studio` has to list a version.

It is a download of about 190 MB, and needs Ubuntu or Pop!_OS 24.04 or newer, or Arch. If step 1 found another Bambu Studio, or
`flatpak list | grep -i bambu` does, remove that one first. Otherwise you may be testing the other copy, most of all with the links and files below.

```sh
mise use -g aqua:bambu-studio
```

1. Is **Bambu Studio** in the launcher with its icon, and does its window open?
2. Does the running app have its own icon in the dock, and not a generic one?
3. Open an `.stl` file from the file manager with it.
4. On makerworld.com, choose to open a model in Bambu Studio. That tests the `bambustudio://` links.
5. Does signing in work, and does it find your printer?

To remove it, close it, delete its line from the config, and run `mise prune aqua:bambu-studio`.

### Ghostty

Only once the app is in reel-registry: `mise ls-remote aqua:ghostty` has to list a version. If step 1 found another Ghostty, or
`command -v ghostty` does, remove that one first.

```sh
mise use -g aqua:ghostty
```

1. Is **Ghostty** in the launcher with its icon, and does its window open with a shell?
2. Does the running app have its own icon in the dock, and not a generic one?
3. Does **New Window** in the launcher's context menu open a second window?
4. In Ghostty, does `echo $TERM` say `xterm-ghostty`, and does `top` work?

To remove it, close it, delete its line from the config, and run `mise prune aqua:ghostty`.

## 4. New login

Only if `hicolor` didn't exist in step 1 and icons were missing in step 3. Save your work, log out and in again, and repeat
step 3. The icons should be there now.

## 5. Remove

Quit the apps first: mise keeps a version that is still running. Delete the lines of the three apps from
`~/.config/mise/config.toml`, then:

```sh
mise prune aqua:disktree aqua:girard aqua:steam-in-rust     # names them, so mise removes nothing else
```

It should print `reel: removed …`. Search the launcher again, and on COSMIC the app library too: the apps should be gone.

To go back to how it was before, remove reel as well:

```sh
cp ~/mise-config-backup.toml ~/.config/mise/config.toml     # or delete the lines of reel by hand
mise prune aqua:reel
```

## Results

| Date | System, session | reel, mise | In launcher with icon | Starts | App library, dock | `hicolor` was new: icons after login | Gone after removal |
|---|---|---|---|---|---|---|---|
| 26 December 2026 (reported) | Pop!_OS, COSMIC | not noted | yes | yes | yes | not tested | not tested |
| | GNOME or KDE | | not tested | not tested | n/a | not tested | not tested |
