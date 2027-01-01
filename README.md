# reel

Install desktop apps from GitHub by listing them in your mise config. Launchers and icons appear on Linux
(Ubuntu, Pop!_OS, Arch) and macOS, and they go away again when you remove the app.

reel doesn't install anything itself. [mise](https://mise.jdx.dev) does the downloading, verification, versioning and
removal (`mise prune`), through its `aqua:` backend. reel adds two things:

- **[reel-registry](https://github.com/uxsoft/reel-registry)** is an aqua registry of desktop apps and a few terminal
  programs. Its CI scans every upstream release before it can be installed, and builds the platforms upstream doesn't ship.
- **`reel`** is a small Rust helper that a mise hook runs. It creates and removes `.desktop` files and icons on Linux,
  and copies `.app` bundles into `~/Applications` on macOS. It also unpacks `.deb` packages, which mise can't.

## Install

reel runs on x86-64 Linux with glibc 2.35 or newer (Ubuntu 22.04+, current Arch) and on Macs with Apple silicon. You need
[mise](https://mise.jdx.dev/getting-started.html).

```sh
mise settings add aqua.registries https://github.com/uxsoft/reel-registry
mise use -g aqua:reel && reel setup
```

The first line comes first because mise finds `aqua:reel` only through reel-registry. `reel setup` then adds the hooks to
your global mise config. From reel 0.2.0 on, it also makes mise look for registry changes every hour instead of every week
(`aqua.registry_cache_ttl`), so new apps and approved or withdrawn versions reach you soon. With reel 0.1.0, set that
[yourself](#versions-and-removal). `reel doctor` checks that everything is in place.

Now install apps by their short names:

```sh
mise use -g aqua:disktree             # installs the app, its launcher and its icon
```

Some are terminal programs, which you start by their command. [mc-rs](https://github.com/uxsoft/mc-rs), a file manager,
starts with `mc`:

```sh
mise use -g aqua:mc-rs
mc
```

`aqua:mc-rs` takes over the `mc` command from Midnight Commander and the MinIO client: where mise is active, `mc` starts
mc-rs, also in scripts you run from there. If you need one of those as `mc`, don't install mc-rs this way.

### Rattle: spool and coil

> **Not available yet.** [uxsoft/rattle](https://github.com/uxsoft/rattle) has no release so far. Until reel-registry has scanned the
> first one, mise doesn't find `aqua:spool`.

```sh
mise use -g aqua:spool                # the toolchain manager, like rustup
spool default stable                  # downloads the toolchain with rattle and coil: about 345 MB, 3.3 GB unpacked
coil new hello && cd hello && coil run
```

[spool](https://github.com/uxsoft/rattle) manages toolchains for Anthropic's [Rattle](https://github.com/anthropics/rattle) language.
These are unofficial builds of a research preview.

- **It runs only on x86-64 Linux**, on a processor with AVX2. It needs `tar`, `zstd` and `curl`.
- **The commands are `spool`, `rattle`, `coil`, `rattle-format` and `antt`.** All of them are spool, which starts the program of
  the toolchain you selected. Until there is one, they tell you to run `spool default stable`.
- **Update spool with `mise upgrade`** and the toolchain with `spool update`. `spool self update` doesn't
  work here. Don't follow its hint to run `spool self install`.
- **To remove it,** first run `spool self uninstall` if you installed a toolchain. It deletes `~/.spool`, which mise doesn't know
  about. Without a toolchain there is no such folder, and the command only fails. Then remove spool as described
  [below](#versions-and-removal).
- **Don't also install it with `spool-init.sh` or `spool self install`.** They put a second spool on `PATH`, with the same commands,
  and it updates itself to versions that reel-registry hasn't scanned.
- **Don't pin a version of spool.** Upstream keeps only its newest 30 releases and makes one on every change, so a version can
  disappear within days. A pinned one, also in a `mise.lock`, then can't be installed again. Use `latest`, as the command above
  does. Toolchains are kept, so you can pin those.
- **reel-registry scans spool, not the toolchains.** spool checks those against the SHA-256 in its own releases.

### Blood

```sh
mise use -g aqua:blood                # the compiler, with its standard library
blood new hello && cd hello && blood run
```

[Blood](https://blood-lang.org) is a programming language by [anomalyco](https://github.com/anomalyco/blood). It is an early pre-alpha
and promises no backward compatibility before 1.0.

- **It needs Clang, which mise doesn't install.** On Linux, install the packages `clang` and `lld`, version 16 or newer. Those of
  Ubuntu 22.04 are too old, so get newer ones from [apt.llvm.org](https://apt.llvm.org). A Mac needs macOS 15 or newer and the
  Xcode Command Line Tools. Without Clang, `blood check` and `blood test --engine vm` still work, but `blood run` doesn't.
- **On Linux it needs an Intel Haswell or AMD Zen processor**, or a newer one.
- **Write `aqua:blood`.** Plain `mise use blood` installs it straight from GitHub, including versions that reel-registry hasn't scanned.
- **Update it with `mise upgrade`.** `blood update` puts a second compiler in `~/.blood`, which reel-registry hasn't scanned.
- **A project can ask for another compiler.** If its `package.blood` or `workspace.blood` pins a version you don't have, Blood offers to
  download it to `~/.blood`, also unscanned. With `BLOOD_TOOLCHAIN_AUTO=0` in your environment it refuses instead.
- **After removing it,** delete `~/.cache/blood` and, if it exists, `~/.blood`. mise doesn't know about them.

### Claude and Codex

```sh
mise use -g aqua:claude-desktop       # Claude, with Claude Code and Cowork
mise use -g aqua:codex-desktop        # Codex, which OpenAI ships as part of the ChatGPT app
```

They need reel 0.2.0 or newer. `reel --version` shows yours, and `mise upgrade aqua:reel` updates it.

- **Codex appears as "ChatGPT"** in the launcher. Since July 2026 OpenAI no longer has a separate Codex app.
- **The commands are `claude-desktop` and `codex-desktop`.** `claude` and `codex` stay the command-line programs.
- **They come straight from Anthropic and OpenAI.** On Linux mise downloads the vendor's `.deb`, and reel unpacks it into mise's
  folder. The package's scripts don't run, so it adds no apt repository and needs no `sudo`.
- **System libraries aren't installed for you**, as `apt` would do. Most desktops have them (GTK 3, NSS, ALSA, libsecret). If an
  app doesn't start, run its command in a terminal to see what is missing. Cowork in Claude also needs QEMU: on Ubuntu,
  `qemu-system-x86`, `ovmf` and `virtiofsd`.
- **On macOS both apps update themselves**, also to versions that reel-registry hasn't scanned.
- **The Linux versions are previews.** Anthropic supports Ubuntu 22.04+ and Debian 12+, OpenAI Ubuntu 24.04+, Debian 13, Fedora
  and Arch.

### Ubuntu

Ubuntu 23.10 and newer blocks the sandbox of Chromium-based apps outside the system folders, so Claude and Codex may not start.
`reel doctor` tells you if that applies to you. Pop!_OS isn't affected. Allow the two apps once:

```sh
sudo tee /etc/apparmor.d/reel-apps >/dev/null <<'EOF'
abi <abi/4.0>,
include <tunables/global>

profile reel-apps @{HOME}/.local/share/mise/installs/aqua-*-desktop/*/deb/usr/lib/{claude-desktop/claude-desktop,chatgpt/ChatGPT} flags=(unconfined) {
  userns,
}
EOF
sudo apparmor_parser -r /etc/apparmor.d/reel-apps
```

These files are in your home folder, so any program you run could replace them and get the same permission. If you moved
mise's folder with `MISE_DATA_DIR`, change the path.

### Bambu Studio

> **Not available yet.** reel-registry is still checking the first version. Until it is approved, mise doesn't find
> `aqua:bambu-studio`.

```sh
mise use -g aqua:bambu-studio         # Bambu Lab's slicer for 3D printers
```

- **On Linux it needs Ubuntu or Pop!_OS 24.04 or newer, or Arch.** It doesn't start on 22.04, whose glibc is too old.
- **It needs FUSE and WebKitGTK 4.1**, because it is an AppImage that uses the system's libraries. Most desktops have both. If it
  doesn't start, install `fuse3 libwebkit2gtk-4.1-0` on Ubuntu, or `fuse3 webkit2gtk-4.1` on Arch.
- **At the first start on Linux** it may ask whether to use the system's SSL certificates. Tick "Remember my choice" and answer Yes.
- **Update it with `mise upgrade`.** When the app announces a new version, it only opens the download in your browser. mise offers
  the version once reel-registry has scanned it.
- **If it says "The Bambu Studio needs an upgrade",** Bambu Lab requires the new version. No, or closing the message, quits the
  app. Yes opens the download in your browser and the app keeps running, so answer Yes, ignore the download, and run
  `mise upgrade` later. The message can come back at every start until then.
- **The network plugin isn't scanned.** For signing in and printing over the network, the app downloads this closed-source plugin from Bambu Lab
  itself.
- **Bambu Lab sometimes withdraws old versions**, as it [announced in December 2026](https://github.com/bambulab/BambuStudio/issues/13814).
  A version you pin can then no longer be installed, but one that is installed stays. Write versions with all four numbers, as in
  `aqua:bambu-studio@02.09.02.65`.

### Ghostty

```sh
mise use -g aqua:ghostty              # a terminal emulator
```

- **The Linux version isn't an official one.** Ghostty's project makes only the macOS app. The Linux one is the AppImage from
  [pkgforge-dev/ghostty-appimage](https://github.com/pkgforge-dev/ghostty-appimage), a community project that builds it from
  Ghostty's signed source.
- **On Linux it needs FUSE.** If it doesn't start, install `fuse3`. It brings all other libraries itself.
- **If a program says "unknown terminal" under `sudo`,** it can't find Ghostty's terminal description, because that is inside
  the AppImage. Run this once in Ghostty:
  ```sh
  infocmp -x xterm-ghostty | sudo tic -x -
  ```
- **On macOS it can update itself,** also to versions that reel-registry hasn't scanned. To prevent that, add `auto-update = off` to
  Ghostty's config and update with `mise upgrade`.

## Versions and removal

If mise finds no version, the newest release is usually less than 24 hours old. Then name the version, as described below. For
spool there is a second cause: upstream may have deleted every version that reel-registry approved. Naming one doesn't help then, so
wait until a newer one is approved.

If mise says `no aqua-registry found`, its copy of reel-registry may be older than the app. By default mise refreshes the copy
only once a week. Make that every hour, then try again:

```sh
mise settings set aqua.registry_cache_ttl 1h
```

`reel setup` does this from reel 0.2.0 on. If the error stays, check the app's name, and whether this page marks it as
"Not available yet".

To remove an app, close it, delete its line from `~/.config/mise/config.toml` and name it in `mise prune`:

```sh
mise prune aqua:disktree
```

Without a name, `mise prune` deletes every tool version that no config asks for, also those unrelated to reel.
`mise prune --dry-run` shows which.

mise hides releases that are less than 24 hours old (its setting `minimum_release_age`). To install one sooner, name the
version: `mise use -g aqua:reel@0.1.0`.

How it all works: [docs/DESIGN.md](docs/DESIGN.md).

### Verify a download

mise checks the checksum and the build provenance of `aqua:reel` by itself. To check an archive from the
[releases](https://github.com/uxsoft/reel/releases) by hand:

```sh
gh attestation verify reel-*.tar.gz --repo uxsoft/reel \
  --signer-workflow uxsoft/reel/.github/workflows/release.yml
```

## Development

mise installs the Rust toolchain:

```sh
mise install
mise exec -- cargo test
mise exec -- cargo clippy --all-targets -- -D warnings
mise exec -- cargo fmt --check
```

Set `REEL_REGISTRY` to a URL or a local folder to use another registry.

### End-to-end tests

`tests/e2e.sh` installs, upgrades and removes the apps with the real mise. CI runs it on Ubuntu, Arch and macOS
(`e2e.yml`). To run it on Linux, give it an empty home folder. It needs `desktop-file-validate` and downloads about 500 MB:

```sh
mise exec -- cargo build
GITHUB_TOKEN=$(gh auth token) HOME=$(mktemp -d) CI=true tests/e2e.sh fixture target/debug
```

What needs a real desktop session is in [docs/manual-desktop-test.md](docs/manual-desktop-test.md).

### Release

1. Set the new version in `Cargo.toml`, run `cargo build` so that `Cargo.lock` follows, and merge it.
2. Push the tag: `git tag v0.2.0 && git push origin v0.2.0`.

`release.yml` builds, attests and publishes the archives. It fails if the tag and `Cargo.toml` differ. After that,
reel-registry's watcher proposes the version, and mise offers it once the scan has passed.

## Licence

MIT, see [LICENSE](LICENSE).
