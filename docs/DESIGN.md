# reel: GitHub desktop apps through mise and our own aqua registry

Status: proposal, 2026-12-24.

reel lets you install third-party desktop apps from GitHub the way mise installs CLI tools. You list them in a config
file, and launchers and icons appear and disappear with them. We write two things ourselves:

1. **`uxsoft/reel-registry`**: an aqua registry with one recipe per app. Its CI scans every upstream
   version before mise can install it (except usually the first one in a new recipe, §7.3), and builds the platforms upstream
   doesn't ship.
2. **`reel`**: a small Rust helper (this repo). A global mise hook calls it after every install and uninstall. It creates or
   removes the desktop integration: `.desktop` files and icons on Linux, and the `.app` in `~/Applications` on macOS.

mise does everything else: resolving versions, downloading, verifying signatures, extracting, versioned installs, the
lockfile, and removal.

---

## 1. Goals and non-goals

**Goals**
- Declarative installs. Adding an app to the config installs it. Removing it and running `mise prune` uninstalls
  it, including its launcher and icons.
- Desktop apps with icons on Ubuntu, Pop!_OS, Arch (GNOME, KDE and COSMIC) and macOS. Targets: `linux-x64` and `macos-arm64`.
- Building as little as possible. We use upstream release files whenever they exist, and build only the missing
  platforms.
- Security: integrity and provenance checks on the client, malware and vulnerability scanning in the registry, and
  an allow-list so only approved versions can be installed.
- Per-user installs, with no sudo.

**Non-goals**
- Our own download and install engine (mise already has one).
- A wrapper CLI over mise.
- Windows, and Linux on arm64.
- System-wide installs.
- Installing apps that aren't in reel-registry.
- Building from source on the user's machine.
- Runtime sandboxing (future work).
- Per-directory app sets. Desktop apps are installed globally with `mise use -g`.

## 2. Why mise and aqua

| Need | Provided by |
|---|---|
| Find versions from GitHub releases, pick the right file per OS and arch | mise `aqua:` backend + our recipes |
| Checksums, GitHub artifact attestations, cosign, SLSA, minisign | mise (`aqua.github_attestations`, `aqua.cosign`, `aqua.slsa`, `aqua.minisign`; all on by default) |
| Pinned versions and checksums | `mise.lock` |
| Versioned installs, upgrades | `mise install`, `mise upgrade` |
| Removal when an app leaves the config | `mise prune` (`mise ls --prunable` to preview) |
| Custom registry | the `aqua.registries` setting (searched before mise's bundled aqua registry) |
| Run code after install and uninstall | global `[hooks] postinstall` / `postuninstall` (env: `MISE_INSTALLED_TOOLS`, `MISE_UNINSTALLED_TOOLS`) |
| `.desktop` files, icons, `.app` in `~/Applications` | **missing**, so the `reel` helper does it |
| Scanning a version before it can be installed | **missing**, so reel-registry CI and the allow-list do it |
| Platforms upstream doesn't ship | **missing**, so reel-registry builds them |

Alternatives we rejected:
- **mise's own registry.** It needs about 5k stars and doesn't accept outside PRs.
- **Upstream aqua-registry.** It has no star threshold, but GUI downloads have been left out before (only the CLI
  part of czkawka was taken), and we couldn't add desktop metadata or a scan gate.
- **Soar.** It has good Linux desktop integration but doesn't run on macOS.
- **mise `macos-app:`.** It is macOS only and has no prune.

## 3. User experience

### One-time setup
```sh
mise use -g aqua:reel            # the helper (our own release, listed in reel-registry)
reel setup                       # edits ~/.config/mise/config.toml, see below
```
`reel setup` adds the following with `toml_edit`, so existing comments and order survive. You can also add it by hand:
```toml
[settings]
aqua.registries = ["https://github.com/uxsoft/reel-registry"]
aqua.registry_cache_ttl = "1h"   # mise's default is a week, see §10

[hooks]
postinstall   = "reel desktop sync"
postuninstall = "reel desktop sync"
```
Bootstrap note: until reel-registry is configured, `aqua:reel` can't be found. So the docs say to run
`mise settings add aqua.registries https://github.com/uxsoft/reel-registry` first, then `mise use -g aqua:reel`.

### Everyday use
```sh
mise use -g aqua:disktree                  # install + launcher + icon
mise use -g aqua:girard@0.1                # semver prefix
mise upgrade                               # update within the requested ranges
# delete a line from ~/.config/mise/config.toml, then:
mise prune aqua:disktree                   # uninstall; the hook removes the launcher and icon
reel doctor                                # check that the setup is healthy
```
The resulting config section, which is easy to keep in dotfiles together with `mise.lock`:
```toml
[tools]
"aqua:reel"          = "latest"
"aqua:disktree"      = "latest"
"aqua:girard"        = "0.1"
"aqua:steam-in-rust" = "0.24"
```

### Short names
Every reel-registry recipe declares an aqua **alias**, so users type `aqua:disktree` instead of `aqua:tobi/disktree`.
mise applies an alias only inside the registry that defines it, and searches `aqua.registries` before its bundled
registry. This was tested with mise 2026.12.16 and a local copy of the disktree recipe:
`mise use -g aqua:disktree@0.11.0` installed it and wrote `"aqua:disktree" = "0.11.0"`.

- **Short names are the documented form.** The long `aqua:owner/repo` form keeps working, but mise treats
  `aqua:disktree` and `aqua:tobi/disktree` as two different tools, with separate installs. If a config lists both,
  the app is installed twice. `reel doctor` warns about this, and the docs show only the short form.
- **It fails closed.** Without reel-registry configured, `aqua:disktree` fails with "not found". The bundled aqua
  registry uses only `owner/repo` names, so it can't resolve a short name to a different app.
- **Naming rule.** Names are lowercase `^[a-z0-9][a-z0-9-]*$`, usually the repo name in kebab-case. A shorter,
  well-known product name is allowed (`girard` for `uxsoft/girard-rs`). Names never contain `/`. They are unique
  across the registry, and lint enforces that.
- **What mise reports.** `mise ls --json` shows the tool as `aqua:disktree` (install dir `installs/aqua-disktree/`),
  so the helper resolves aliases back to `owner/repo` (§8.2).

Seed names: `disktree` (tobi/disktree), `girard` (uxsoft/girard-rs), `steam-in-rust` (madonchik123/SteamInRust),
`reel` (uxsoft/reel).

## 4. Platform coverage of the seed apps (as of 2026-12-24)

| App | linux-x64 | macos-arm64 | Desktop assets |
|---|---|---|---|
| tobi/disktree 0.11.0 | upstream tar.gz | upstream zip (`disktree.app`) | `disktree.desktop.in` + `disktree.svg` in the archive |
| uxsoft/girard-rs 0.1.66 | upstream tar.gz (`bin/ lib/ share/`) | upstream tar.gz (`Girard.app`) | `share/applications/dev.uxsoft.Girard.desktop`, hicolor icons |
| madonchik123/SteamInRust 0.24.1 | **registry build** | upstream dmg | macOS: in the .app. Linux: the registry supplies a `.desktop` file + icon from upstream `assets/icon-256.png` |

linux-arm64 isn't a target, not even for disktree, whose upstream ships it. girard would have needed our own build there,
with its bundled Chromium (CEF).

Checksums upstream: disktree publishes `<asset>.sha256` per file, girard publishes `SHA256SUMS`, and SteamInRust publishes
`SHA256SUMS-macos.txt`. None of them publishes GitHub artifact attestations yet. The scan pipeline should note that
attestations would be welcome upstream.

## 5. reel-registry layout

```
uxsoft/reel-registry
├── registry.yaml                     # generated: merges every pkgs/**/registry.yaml (aqua's generator)
├── pkgs/
│   ├── tobi/disktree/
│   │   ├── registry.yaml             # aqua package definition (hand-written, allow-list edited by CI)
│   │   ├── pkg.yaml                  # aqua test file: versions to test-install
│   │   └── reel.toml                 # desktop sidecar (aqua ignores it)
│   ├── uxsoft/girard-rs/…
│   ├── madonchik123/SteamInRust/
│   │   ├── registry.yaml
│   │   ├── reel.toml
│   │   └── files/                    # files the registry supplies for desktop integration
│   │       ├── steam-in-rust.desktop
│   │       └── steam-in-rust.png
│   └── uxsoft/reel/registry.yaml     # the helper itself
├── builds/
│   ├── lib.sh                              # shared helpers
│   └── madonchik123/SteamInRust/build.sh   # gap build: linux-x64 (plus patches/, if upstream needs them)
├── candidates/<owner>/<repo>/<version>.json  # a version being checked, added by watch.yml's PR (§7.1)
├── scans/<owner>/<repo>/<version>.json     # scan records of approved versions (§7.2), often not the first one (§7.3)
├── schema/                           # JSON Schemas: reel.toml, candidates/, scans/, build.json (and samples that test them)
├── policy/                           # conftest policies for lint: aqua's, plus reel's aliases and allow-list
│                                     # yara-ignore.txt: YARA rules with known false positives
├── scripts/                          # watch.py, build.py, scan.py + smoke.sh, approve.py, yank.py, allowlist.py (with tests),
│                                     # check-reel-toml.sh
└── .github/workflows/
    ├── lint.yml       # aqua schema + lint, exactly one unique alias per package that follows the naming rule,
    │                  # reel.toml schema, desktop-file-validate
    ├── watch.yml      # cron: new upstream releases → PR
    ├── build.yml      # gap builds → release <app>-v<version> with attestations
    ├── scan.yml       # scan + smoke install, on version-bump PRs
    ├── approve.yml    # add the version to the allow-list and merge, or label the PR blocked
    └── yank.yml       # withdraw an approved version
```

### 5.1 The allow-list gate (`version_overrides`)

aqua checks the top-level `version_constraint` first. If it doesn't match, it tries `version_overrides` in order. Every
reel recipe ends with this pattern. **Only the CI bot edits the constraints.**

```yaml
    version_constraint: Version in ["v0.10.0", "v0.11.0"]     # every approved upstream tag, one by one
    version_overrides:
      - version_constraint: Version == "v0.10.1"               # a yanked version
        error_message: "disktree v0.10.1 was yanked by reel-registry: see scans/tobi/disktree/0.10.1.json"
      - version_constraint: "true"                             # everything else
        error_message: "This version has not been scanned by reel-registry yet. Pin the newest approved version or retry later."
```

- **A list, not a range.** `semver("<= 0.11.0")` would also approve versions nobody scanned: ones that were skipped, and
  backports published later. With a list, anything that isn't on it fails closed.
- **Tags exactly as upstream spells them**, including the `v`. If mise can't look up the release tag, it tries both
  `0.12.0` and `v0.12.0` and accepts either match. Leaving a version off the list blocks both spellings, but excluding
  only one of them would not.
- **Pre-releases** are listed like any other tag, for example `"v1.0.0-rc.1"`.
- **An empty list** (`Version in []`) is allowed only next to a yank. Yanking the last approved version leaves one, so a bad
  release can always be pulled at once. Nothing is installable then, and mise reports "no versions found" for `latest`.
  The watcher proposes the newest release that isn't yanked or rejected, even if it is older.
- **No `no_asset` next to `error_message`.** mise checks `no_asset` first, and then prints "no asset released" instead of
  the message.

`policy/reel/allowlist.rego` enforces all of this in lint, and that no yanked tag is still on the list.

Until CI approves a new upstream release and mise sees the approval (§10), `latest` resolves to the previous approved
version, and asking for the new one explicitly fails. This is on purpose. Recipes that use `version_overrides` for real format changes keep those entries above the
catch-all, and these entries need the same explicit list of tags, because they install something too.

### 5.2 Example: `pkgs/tobi/disktree/registry.yaml`

```yaml
packages:
  - type: github_release
    repo_owner: tobi
    repo_name: disktree
    aliases:
      - name: disktree            # mise use -g aqua:disktree
    description: A treemap for finding and removing what fills your disk
    supported_envs: [linux/amd64, darwin/arm64]
    asset: disktree-{{trimV .Version}}-{{.Arch}}-{{.OS}}.{{.Format}}
    format: tar.gz
    replacements:
      amd64: x86_64
      arm64: aarch64
      darwin: macos
    files:
      - name: disktree
        src: disktree-{{trimV .Version}}-{{.Arch}}-{{.OS}}/disktree
    checksum:
      type: github_release
      asset: "{{.Asset}}.sha256"
      algorithm: sha256
    overrides:
      - goos: darwin
        format: zip
        files:
          - name: disktree
            src: disktree.app/Contents/MacOS/disktree
    version_constraint: Version in ["v0.11.0"]
    version_overrides:
      - version_constraint: "true"
        error_message: "This version has not been scanned by reel-registry yet."
```

`pkgs/tobi/disktree/reel.toml`:
```toml
app_id = "disktree"

[linux.desktop]
# A template inside the archive. Placeholders are filled in by reel.
template = "disktree-{version}-{arch}-linux/disktree.desktop.in"
substitute = { BINDIR = "{install_dir}/disktree-{version}-{arch}-linux", VERSION = "{version}" }

[[linux.icons]]
src = "disktree-{version}-{arch}-linux/disktree.svg"
size = "scalable"
name = "disktree"

[macos]
app = "disktree.app"
```

### 5.3 Example: `pkgs/uxsoft/girard-rs/registry.yaml` (upstream files with a different layout on macOS)

```yaml
packages:
  - type: github_release
    repo_owner: uxsoft
    repo_name: girard-rs
    aliases:
      - name: girard              # mise use -g aqua:girard
    description: Desktop agent orchestrator for coding agents
    supported_envs: [linux/amd64, darwin/arm64]
    asset: girard-{{trimV .Version}}-{{.OS}}-{{.Arch}}.tar.gz
    format: tar.gz
    replacements:
      amd64: x86_64
      darwin: macos
    files:
      - name: girard
        src: girard-{{trimV .Version}}-{{.OS}}-{{.Arch}}/bin/girard
    checksum:
      type: github_release
      asset: SHA256SUMS
      algorithm: sha256
    overrides:
      - goos: darwin
        files:
          - name: girard
            src: girard-{{trimV .Version}}-macos-arm64/Girard.app/Contents/MacOS/girard
    version_constraint: Version in ["v0.1.66"]
    version_overrides:
      - version_constraint: "true"
        error_message: "This version has not been scanned by reel-registry yet."
```

`pkgs/uxsoft/girard-rs/reel.toml`. girard ships an FHS tree, so reel copies the files as they are and only rewrites `Exec`:
```toml
app_id = "dev.uxsoft.Girard"

[linux.desktop]
file = "girard-{version}-linux-{arch}/share/applications/dev.uxsoft.Girard.desktop"
exec = "{install_dir}/girard-{version}-linux-{arch}/bin/girard"   # replaces the bare `Exec=girard`

[linux]
icon_tree = "girard-{version}-linux-{arch}/share/icons/hicolor"   # copy every size

[macos]
app = "girard-{version}-macos-arm64/Girard.app"
```

### 5.4 Example: `pkgs/madonchik123/SteamInRust/registry.yaml` (dmg on macOS, gap build on Linux)

```yaml
packages:
  - type: github_release
    repo_owner: madonchik123
    repo_name: SteamInRust
    aliases:
      - name: steam-in-rust       # mise use -g aqua:steam-in-rust
    description: The Steam desktop client, rewritten in Rust
    supported_envs: [linux/amd64, darwin/arm64]
    # macOS: upstream dmg
    asset: SteamInRust-{{trimV .Version}}-macos.dmg
    format: dmg
    checksum:
      type: github_release
      asset: SHA256SUMS-macos.txt
      algorithm: sha256
    files:
      - name: steam-in-rust
        src: SteamInRust.app/Contents/MacOS/steam-rs
    overrides:
      - goos: linux
        # Upstream has no Linux build, so build.yml makes one.
        type: http
        url: https://github.com/uxsoft/reel-registry/releases/download/SteamInRust-v{{trimV .Version}}/steam-in-rust-{{trimV .Version}}-linux-{{.Arch}}.tar.gz
        format: tar.gz
        replacements: {amd64: x86_64}
        checksum:
          type: http
          url: https://github.com/uxsoft/reel-registry/releases/download/SteamInRust-v{{trimV .Version}}/SHA256SUMS
          algorithm: sha256
        github_artifact_attestations:                     # checked by aqua, not by mise (§6)
          repository: uxsoft/reel-registry
          signer_workflow: uxsoft/reel-registry/.github/workflows/build.yml
        files:
          - name: steam-in-rust
    version_constraint: Version in ["v0.24.1"]
    version_overrides:
      - version_constraint: "true"
        error_message: "This version has not been scanned by reel-registry yet."
```

`pkgs/madonchik123/SteamInRust/reel.toml`:
```toml
app_id = "steam-in-rust"

[linux.desktop]
registry_file = "files/steam-in-rust.desktop"   # supplied by the registry, not by upstream
exec = "{install_dir}/steam-in-rust"

[[linux.icons]]
registry_file = "files/steam-in-rust.png"       # copied from upstream assets/icon-256.png
size = "256x256"
name = "steam-in-rust"

[macos]
app = "SteamInRust.app"
```

### 5.5 Apps that mise can't get from GitHub directly: Claude, Codex, Bambu Studio and Ghostty

These recipes have a `vendor.toml`, which tells the watcher and the scan where the vendor publishes. It has one of three forms:

- `[apt]` and `[macos]`, for an app on its vendor's own server: the apt repository with its pinned signing key, the macOS
  feed, and the Apple team that signs the app.
- `[github]`, for an app whose GitHub releases lack checksums or have file names that a recipe can't spell out: the
  repository, the Apple team, and a regular expression for each platform's file.
- `[github]` with only the Linux file, and `[macos]`, for an app whose platforms come from different places.

#### On the vendor's own server: Claude and Codex

`anthropic.com/claude-desktop` and `openai.com/codex-desktop` come from their vendors' own servers. OpenAI merged Codex into the ChatGPT app
in July 2026, so `codex-desktop` installs that app, and its launcher says "ChatGPT". Three things differ from the other recipes:

- **Versions.** mise can list versions only from GitHub. For each new version, the watcher publishes a release in
  reel-registry, tagged `claude-desktop-<version>` or `codex-desktop-<version>`. It holds `SHA256SUMS` and `vendor.json` (the
  addresses), and nothing of the vendor's, because these apps are proprietary. The recipe names reel-registry as its repo, with a `version_prefix`, and has
  `type: http` with the vendor's URL. mise checks the download against our `SHA256SUMS`. So apps with a `vendor.toml` are better protected
  than the other GitHub apps: if a vendor replaces the file of an approved version, the install fails.
- **`.deb` on Linux.** mise can't unpack this format. The recipe has `format: raw`, so mise saves the package under the command's
  name, and reel unpacks it (`[linux.deb]`, §8.2). Until reel has run, the command doesn't work.
- **URLs with a hash.** The URL of Claude's macOS zip holds a different hash for every version. It is a template variable
  (`vars`), and `approve.yml` adds one `version_overrides` entry per approved version that sets it. The list at the top of such
  a recipe is always empty.

```yaml
    version_constraint: Version in []
    version_overrides:
      - version_constraint: Version in ["claude-desktop-20.3155.1"]
        vars:
          - name: macos_build
            default: 36341367c8cb1f07dc05a61b28902830e86018f4
```

The commands are `claude-desktop` and `codex-desktop`, because `claude` and `codex` are the command-line programs. On macOS,
naming the program in the recipe would put `Claude.app/Contents/MacOS` on `PATH`, and on a disk that ignores case, `claude` would
start the desktop app. So the recipe names the whole app (`src: Claude.app`, `link: bin/claude-desktop`). mise then makes a link to the
app in `bin`, and reel replaces it with a script that starts the program (`macos.command`). A link to the program wouldn't do:
both apps look for their files from the path they were started with, and fail (tested on macOS 26).

#### On GitHub, but without checksums or fixed file names: Bambu Studio

`bambulab.com/bambu-studio` is on GitHub, but mise can't use its releases directly. So reel-registry publishes a release for each version here too,
tagged `bambu-studio-<version>`:

- Upstream's releases have no checksum file. Our `SHA256SUMS` holds the sha256 that GitHub lists for each file, so a file that upstream replaces
  later no longer installs.
- The file names hold the build time, and their spelling changes between releases. Its `vendor.toml` has `[github]` with a regular expression per
  platform, and the names that match become the recipe's `vars` (`linux_file`, `macos_file`).
- Its versions have four numbers with leading zeros, such as `02.09.02.65`. The watcher accepts those besides semver.

On Linux it ships only AppImages. mise saves the one for Ubuntu 24.04 as it is (`format: raw`), and it runs through FUSE. reel doesn't unpack it, so
the registry supplies the `.desktop` file and the icons. The file for Ubuntu 22.04 is no alternative: that of 02.09.02.65 needs
`libtiff.so.5`, which newer systems don't have. The other one needs glibc 2.38, so the app doesn't run on 22.04.

#### From two places: Ghostty

`ghostty.org/ghostty` has no usable GitHub releases at all. Its project publishes only the macOS app, on its own server, with a
Sparkle feed. The Linux file is the AppImage of a community project, `pkgforge-dev/ghostty-appimage`. Other ways to get a Linux
version were worse: Ghostty 1.4 needs GTK 4.18 and libadwaita 1.7, which Ubuntu 24.04 doesn't have, so our own build would have to
bundle GTK, and the community's `.deb` packages no longer support 24.04.

- A version counts once the AppImage's release and the macOS feed both have it. The AppImage came out a day after Ghostty 1.4.0.
- The file names hold only the version, so the recipe spells them out and needs no `vars`. Its allow-list is the usual one, in
  `version_constraint`.
- The AppImage brings all its libraries, also glibc, so it runs on Ubuntu 22.04 too. Its file system is DwarFS (§7.2).
- The registry supplies the launcher and the icons. `app_id` is `com.mitchellh.ghostty`, the ID of Ghostty's windows. Upstream's
  `DBusActivatable=true` is left out, because it needs a D-Bus service file, which reel doesn't install.

### 5.6 Sidecar schema (`reel.toml`)

| Key | Meaning |
|---|---|
| `app_id` | Base name for the `.desktop` file and the icon. Must match `^[A-Za-z0-9._-]+$`. |
| `linux.desktop.file` | Path in the install dir of a ready `.desktop` file. |
| `linux.desktop.template` + `substitute` | Path in the install dir of a template with `@KEY@` placeholders. |
| `linux.desktop.registry_file` | A file in the registry next to the sidecar. |
| `linux.desktop.exec` | Overrides the program path in every `Exec`/`TryExec` (arguments such as `%f` are kept). The program in `Exec` must have the same file name: a wrapper such as `sh -c` or `gamemoderun`, or another program, is an error. For those, use `registry_file` with the right `Exec`. Needed unless the file already names an absolute path in the install dir. |
| `linux.deb` | `{file, program}`: `file` is the name under which mise saved a `.deb`, and `program` the path of the program in the package. reel unpacks the package into `deb/` in the install dir, so the other paths start with `deb/`. Needs reel 0.2.0: older versions skip the app with an error. |
| `linux.icons[]` | `{src \| registry_file, size, name}`. `size` is `scalable` or `NxN`. |
| `linux.icon_tree` | A hicolor-style tree. reel copies its app icons, `<size>/apps/*.{png,svg,xpm}`, and skips everything else, such as `index.theme`. An icon in `linux.icons` wins over one of the same name and size in the tree, whatever its format. |
| `macos.app` | Path in the install dir of the `.app` bundle. |
| `macos.command` | `{file, program}`: `file` is the path in the install dir of the link that mise made for the command, and `program` the path of the program in the app. reel replaces the link with a script that starts the program. For apps that can't be started through a link. Needs reel 0.2.0. |
| `scan.version_args` | Arguments that make the program print something and exit with 0 without opening a window, e.g. `["--version"]`. The smoke test starts the program with them (§7.2). The reel helper ignores `[scan]`. |
| `scan.ubuntu` | `"24.04"` runs the smoke test there instead of on Ubuntu 22.04, for apps that don't support the older one. |
| `watch.prerelease` | `true` lets the release watcher propose upstream pre-releases (§7.1). The reel helper ignores `[watch]`. |

Variables: `{version}` (without the `v`), `{arch}` (`x86_64`; `aarch64` on macOS), `{install_dir}` (the mise install path).
Every resolved path must stay inside the install dir, or inside the sidecar's own registry folder. There are no
scripts and no URLs.

## 6. Gap builds

A gap build is our own build of a platform that upstream doesn't ship.

- `builds/<owner>/<repo>/build.sh` runs in the upstream checkout and gets `VERSION`, `TARGET` and `OUT_DIR`. It installs the
  system libraries it lists at its top, and writes one archive. The file layout must match the recipe's `files` and
  `reel.toml` paths. `builds/lib.sh` holds shared helpers. The logic of the workflow is in `scripts/build.py`.
- `build.yml` is started by `watch.yml` with `candidate` when a new version appears, or by hand with
  `release=<owner>/<repo>@<tag>` for a version that has no candidate file. Its steps:
  1. Check out the `commit` from the candidate file (§7.1). The watcher resolved the tag once, and build and scan never
     resolve it again, so they, the PR and the lockfile scan all refer to the same source even if upstream moves the tag.
     Only a build started by hand resolves the tag itself, once, at the start.
  2. Build on a **native runner**: `ubuntu-22.04` (glibc 2.35 baseline, so it runs on Ubuntu 22.04+ and current Arch) or
     `macos-15` (only if the macOS build is missing). The build job has no secrets and can only read.
  3. macOS: ad-hoc sign (`codesign --force --deep -s -`), because Apple silicon refuses unsigned arm64 code.
  4. In a separate job that runs no upstream code: write `SHA256SUMS` and attest every archive with
     `actions/attest-build-provenance`.
  5. Publish to the reel-registry release `<repo>-v<version>` (for example `SteamInRust-v0.24.1`), with a `build.json`
     that names the upstream `commit` and the sha256 of every archive (`schema/build.schema.json`).
- **Changing a release.** These rules keep a scan from passing on one archive while users get another. Whether a version is
  approved or yanked is read from `main`. The first row that matches applies:

  | The version and its release | What the build does |
  |---|---|
  | The version is yanked | fails and changes nothing |
  | The release holds a complete build of this commit | nothing |
  | Approved, and the release is incomplete or from another commit | fails and changes nothing |
  | Approved, and there is no release | publishes only if every archive has the sha256 in `scans/<owner>/<repo>/<version>.json`, otherwise fails |
  | Not approved, and there is no release | fills a draft, then publishes it, so nobody sees half a release |
  | Not approved, and the release is incomplete or from another commit (upstream moved the tag) | deletes `build.json` first, replaces the archives, uploads the new `build.json` last |

  An approved version is installable at once, so nothing may reach its release that wasn't scanned. Without a passed scan
  record of the same commit, the build stops before it compiles anything. Most builds aren't reproducible, so rebuilding a
  deleted release usually fails too. The way out is to approve a newer version.

  Before it publishes, a build from a candidate also checks that its commit is still the head of the PR branch, so an older
  run can't overwrite a newer one.
- **Toolchain and lockfile.** The channel comes from upstream's `rust-toolchain.toml`, without a host suffix (SteamInRust
  names a Windows toolchain), or is `stable`. Builds use `cargo build --locked --release`. If upstream raised its version only
  in `Cargo.toml`, `build.sh` first corrects upstream's own crates in `Cargo.lock`, and fails if any third-party crate
  would change.
- **Patches.** Upstream may not support the platform yet. `patches/` next to `build.sh` may hold fixes, as small as
  possible and only for what is proven broken. A patch that no longer applies fails the build. `build.sh` then starts the
  program once, because neither upstream nor the scan does.
- If a platform can't be built, the recipe drops it from `supported_envs` and says why in a comment.
- **Attestations in overrides.** aqua `overrides` can carry `github_artifact_attestations`, and its `repository` field can
  name reel-registry instead of the app's repo. The aqua CLI verifies it, with our build workflow as `signer_workflow`.
  mise (2026.12.17) reads the block but ignores `repository`: it asks the app's repo, finds no attestation, and installs
  without one and without a warning. So with mise, the checksum file from our release covers integrity. The scan verifies the
  attestation before a version is approved, and anyone can check it with
  `gh attestation verify <file> --repo uxsoft/reel-registry --signer-workflow uxsoft/reel-registry/.github/workflows/build.yml`.

## 7. Registry CI pipeline

```
watch (hourly) ──► PR "disktree 0.11.0 → 0.12.0"
                     │
                     ├─► build (only for platforms that need a gap build)
                     │
                     ├─► scan (every platform's artifact)
                     │     ├ upstream checksum file verified, sha256 recorded
                     │     ├ upstream attestation / cosign / SLSA verified when published
                     │     ├ VirusTotal hash lookup (upload if unknown); fail if any engine flags it as malicious
                     │     │  (1-2 engines → label needs-maintainer, a maintainer can accept it)
                     │     ├ ClamAV + YARA rules over the extracted tree
                     │     ├ osv-scanner + cargo audit on the source lockfile at the tagged commit
                     │     │  (warns only)
                     │     ├ OpenSSF Scorecard for the upstream repo (warns only, the score is recorded)
                     │     ├ every file reel.toml names is in the archive, desktop-file-validate
                     │     └ smoke test: `mise install` + start check in ubuntu:22.04 (x64, or 24.04:
                     │        see `scan.ubuntu` in §5.6) and archlinux containers, and on macos-15
                     │
                     └─► approve
                           ├ all blocking checks green, and lint.yml too → bot adds the tag to version_constraint,
                           │  writes scans/<owner>/<repo>/<version>.json, regenerates registry.yaml, merges
                           └ any blocking check red → label `blocked`, version stays uninstallable
```

### 7.1 The release watcher (`watch.yml`)

The watcher runs hourly, or by hand with `package` and `dry_run` inputs. The logic is in `scripts/watch.py`. It finds
apps by reading `pkgs/**/registry.yaml`, so merging a recipe is enough to have an app watched. The exception is a recipe
that uses `version_filter` or `version_source`: the watcher doesn't support those, proposes nothing for the app, and
marks every run as failed until the recipe changes.

- **Which version.** The highest release above the newest approved one, ignoring drafts, yanked and rejected
  versions, and pre-releases (unless `watch.prerelease` is set). Older backports aren't proposed. They stay blocked,
  because they aren't on the allow-list.
- **The PR.** The branch is `watch/<owner>/<repo>/<version>`, labelled `version-bump`. It adds only
  `candidates/<owner>/<repo>/<version>.json` (`schema/candidate.schema.json`): the upstream tag, the commit it resolved
  to, the assets with their digests, `gap_platforms`, and `skipped_versions` for information. It changes no constraint.
- **One open PR per app.** A newer version closes the older PR and labels it `superseded`. The watcher does the same to
  the PR of a release that upstream withdrew. If upstream adds assets or moves the tag, the PR gets a new commit and the
  checks run again.
- **Rejecting a version.** A PR that a maintainer closes stays closed, and the watcher falls back to the next highest
  version that wasn't rejected. `superseded` isn't a rejection, so such a version gets a new PR when its turn comes.
- **Commits by others.** The watcher marks its commits with a `Reel-Watch:` trailer. Once a branch's head commit lacks
  it, for example after `approve.yml` or a maintainer pushes, the watcher doesn't update, close or delete it. If a newer
  version comes out, the PR only gets a comment, so the app can have two open PRs for a while.
- **Starting the checks.** The watcher uses `GITHUB_TOKEN`. GitHub holds `pull_request` runs on such PRs until a
  maintainer approves them (`action_required`), and they can be ignored. The watcher therefore starts `lint.yml`,
  `scan.yml` and, if `gap_platforms` isn't empty, `build.yml` with `workflow_dispatch` on the PR branch, once per head
  commit. It passes `scan.yml` and `build.yml` one input, `candidate` (the path of the JSON file). `lint.yml` takes none.
- **Scan and approve use the right gap build.** Build and scan start at the same time, and after a tag move the release
  of the previous build already exists. So scan waits until the release's `build.json` (§6) names the candidate's
  `commit`, checks every archive against its digests, and records those digests. `approve.yml` merges only if the
  release still has the recorded digests and the PR's head commit is the one that was scanned.
- **Vendor apps** (§5.5). `scripts/vendor.py` runs before the watcher. It checks the signature of the vendor's apt index against the
  pinned key, reads the macOS feed, and takes the newest version that both platforms have. The sha256 of the `.deb` is in the
  signed index. The macOS feed has none, so that file is downloaded once. Then it publishes the release, and the watcher opens
  the PR as usual. The `commit` in the candidate file is the one of reel-registry that the release is tagged at.
  For an app with `[github]` in its `vendor.toml`, `vendor.py` takes the newest release that isn't a pre-release and has exactly one
  matching file per platform. A release that lacks one is left for a later run, and several matches are an error.
  With `[macos]` besides it, the version must also be in the macOS feed.
- **Rate limits.** Upstream responses are cached between runs and requested conditionally. A 304 is free. GitHub
  hashes the token into its ETags and `GITHUB_TOKEN` is new in every run, so the watcher derives the ETag from the cached
  body. If GitHub changes that formula, requests answer 200 again and the run logs a warning.

### 7.2 Scan and approval (`scan.yml`, `approve.yml`)

The logic is in `scripts/scan.py` and `scripts/approve.py`. `scan.yml` runs on the PR branch and starts `approve.yml` on
`main` when it is done.

| Check | Blocks when | Otherwise |
|---|---|---|
| Upstream checksum | the file is missing, or it or GitHub's digest doesn't match | sha256 recorded |
| Attestation, cosign, SLSA | published but doesn't verify | none published, or signed with an unknown key: warn |
| Gap build | `build.json` is missing, invalid or for another commit, a digest differs, or our attestation fails | digests recorded |
| VirusTotal (archives and programs) | any engine says malicious, an error, a timeout, or no API key | suspicious: warn |
| ClamAV, YARA (YARA Forge core rules) | any match, a scan error, or a file over the size limit | - |
| Files | the program, `.desktop` file, icons or `.app` are missing or invalid | - |
| Smoke test | the install fails, mise got another file than the scanned one, or the start check fails | - |
| osv-scanner, cargo audit | never | advisories are recorded: warn |
| OpenSSF Scorecard | never | score recorded |

- **Vendor apps** (§5.5). The checksum check compares the files with our own `SHA256SUMS`, and for the `.deb` also with the signed apt index at the time of the
  release. On macOS the smoke test requires a signature by the vendor's Apple team. osv-scanner, cargo audit and Scorecard only
  warn that the source is closed.
- **`[github]` apps.** The provenance check compares the files with what upstream's release has now, and Scorecard looks at upstream's
  repository. osv-scanner and cargo audit don't run.
- **AppImages.** The malware checks unpack them with `unsquashfs` or, if they use DwarFS, with `dwarfsextract`, without running anything. ClamAV and YARA check the contents too, and
  VirusTotal gets every program and library in them. The smoke test, which comes after those checks, does run a part of the file: it calls the
  AppImage with `--appimage-extract`, so its built-in runtime runs on every scan, although the app itself doesn't start without
  `scan.version_args`. The test then installs WebKitGTK and GStreamer, and fails if a library is still missing.
  An AppImage with its own glibc, such as Ghostty's, uses none of the system's libraries, and `ldd` would mix the two up. For it the test
  requires `scan.version_args` and starts the app, unpacked, because the containers have no FUSE.
- **Bare programs.** Upstream may publish a Linux program as it is, without an archive, as spool does. The recipe then has `format: raw`
  and one file, and the scan treats that file like an unpacked archive. It refuses anything that isn't an ELF program.
- **Large files.** VirusTotal takes files of up to 650 MB. Of a larger archive, such as ChatGPT for macOS, the scan uploads the unpacked contents
  in several zip files below that limit, and says so in the record.
- **Failing closed.** A blocking check that didn't run counts as failed. ClamAV and YARA first have to detect a test file.
- **CVEs only warn.** Most findings are in dependencies whose vulnerable code an app may never reach, and the fix is often a
  major version away. Blocking would keep users on older versions, which usually have the same problem.
- **Start check.** With `scan.version_args` the program is started. Without it, the check covers the architecture and the
  glibc version (Linux) or the code signature (macOS). `reel desktop sync` isn't part of it: the end-to-end tests cover it.
  The signature is checked on a copy of the `.app` without the link that mise adds when a recipe renames the program (§8.2).
- **Command-line programs.** A package without a `reel.toml`, such as reel itself or mc-rs, is one. Only the
  Files check is smaller for it: it just looks for the program in the archive, as there are no desktop files. All other
  checks run as usual, including the malware scans. The start check runs the program with `--version`.
  For spool, osv-scanner and cargo audit have nothing to check: its only lockfile is a `Coil.lock`, which they can't read. So its
  record only warns about that, and known advisories in its dependencies don't show up. The same goes for Blood, whose source
  has no lockfile that they know.
- **Command names.** `files[].name` in the recipe is the command users type. If it differs from the file name in `src` (the
  last part of the path), mise puts a link with that name next to the program. So mc-rs, whose program is `mc-rs`, starts
  with `mc`. Several entries with the same `src` give one program several commands. spool uses this: started as `rattle` or
  `coil`, it runs that program of the selected toolchain. The scan checks such a file once.
- **Isolation.** The smoke test runs the app, so it comes last and gets no secrets. Results travel as job outputs, which
  the app can't change. Only one job sees the VirusTotal key, and no job in `scan.yml` can change code, PRs or releases.
  Its last job may start workflows, which it needs to start `approve.yml`.
- **Who can write.** An audit has to cover four workflows, all with `contents: write`:

  | Workflow | Writes |
  |---|---|
  | `approve.yml` | commits the approval to the PR branch and merges it into `main`, labels and comments |
  | `build.yml`, only its publish job | the gap build releases that users download, and their attestations (`id-token`, `attestations`) |
  | `watch.yml` | `watch/**` branches and their PRs |
  | `yank.yml` | pushes straight to `main` |
- **Approving.** `approve.yml` runs `main`'s code and doesn't trust the record's own verdict: it works it out again from the
  checks and the recipe. It then checks that the PR is open and still at the scanned commit, that it changes only the
  candidate file, that `lint.yml` passed, and that the tag, the upstream files and the gap release are unchanged. It
  commits the approval to the PR branch and merges exactly that commit. If that fails, the branch goes back to the scanned
  commit. The merge goes through the API, because the repo has no branch protection and so no auto-merge.
- **Blocked versions.** The PR gets the label `blocked` and a comment. Their record isn't committed, because the watcher
  leaves branches with other commits alone and would no longer rescan the version after a tag move. It is kept for 90 days
  as the run's `scan-record` artifact.
- **No free runner.** GitHub cancels a job that gets no runner for about 15 minutes, which happens with macOS. If that is the
  only blocker, `approve.yml` repeats the failed jobs, up to 3 times, before it blocks the PR.
- **Accepting a detection.** If 1-2 VirusTotal engines are the only blocker, the PR also gets `needs-maintainer`. A
  maintainer can start `approve.yml` with `accept_virustotal` and a reason, which go into the record. Nothing else can be
  accepted.

### 7.3 Other rules

- **New recipes** arrive as normal PRs, and a maintainer merges them. Only `lint.yml` runs on such a PR: `scan.yml` needs a
  candidate file, and `approve.yml` refuses a PR that changes anything else. So **the first version in a new recipe isn't
  scanned automatically.** Without the steps below, it relies on the maintainer's review and has no scan record. The three
  seed apps and reel started this way. Every later version goes through the scan. A platform that needs a gap build only
  becomes available with the first scanned version, because an approved version without a scan record isn't built (§6).
- **Scanning a first version by hand.** mc-rs 0.2.24 was scanned before its recipe was merged, and has a scan record. New
  recipes should do the same:
  1. Push a branch `test/<app>` with the recipe, whose allow-list names only the older release.
  2. Open a PR against that branch that adds only the candidate file of the version to scan.
  3. Start `lint.yml` and `scan.yml` on the PR's branch. If everything passes, `approve.yml` merges the PR into `test/<app>`.
  4. Copy the candidate file and the scan record into the PR with the real recipe, which lists only the scanned version.
     Then delete the test branch.

  If upstream has no older release, the allow-list in step 1 names a tag that doesn't exist, below the version to scan. For
  spool that is `v0.5.0`. On `main`, the placeholder must not be in the allow-list or in
  `pkg.yaml`. It does stay in the candidate file, as `old_version`. Don't edit that file: the scan record holds its SHA-256.
- **Yanking**: `yank.yml` (inputs `app`, `version`, `reason`), or a PR by a maintainer, removes the tag from the list and
  adds a `Version == "vX"` override with an error message (§5.1). The workflow pushes straight to `main` and writes the
  reason to the scan record. `mise upgrade` then moves users off the version, and the error tells anyone who pinned it.
  A yanked version can't be approved again.
- Secrets: `VIRUSTOTAL_API_KEY` as a repository secret. Workflows use the least `permissions:` they need, and
  actions are pinned by SHA.

## 8. The `reel` helper

### 8.1 Commands
| Command | Purpose |
|---|---|
| `reel desktop sync` | Brings the desktop integration in line with what mise has installed. Safe to run any number of times. The hooks call it. |
| `reel setup` | Adds `aqua.registries`, `aqua.registry_cache_ttl` and the hooks to the global mise config (`toml_edit`). Leaves what is already there, including another cache time. |
| `reel doctor` | Checks: registry configured, hooks present, mise really uses that config (`mise settings get aqua.registries`; `mise trust --show` leaves out the global config, which is always trusted), mise looks for registry changes at least hourly, `~/.local/bin` on PATH, desktop cache tools present, orphaned entries, apps that updated themselves past mise's version, the same app configured under both its short and long name (`aqua:disktree` and `aqua:tobi/disktree`), and whether Ubuntu's AppArmor blocks the sandbox of an app from a `.deb` (§10). |
| `reel list` | Lists the desktop entries and apps reel manages, and which tool each belongs to. |

### 8.2 `reel desktop sync` algorithm
1. `mise ls --global --installed --json`: for every tool, get the tool name, the active version and the install
   path. With short names the tool name is `aqua:disktree`, not `aqua:tobi/disktree`. mise runs in the home directory,
   so a project config has no say. In a `postinstall` hook, reel adds the tools in `MISE_INSTALLED_TOOLS`: `mise use -g`
   runs the hook *before* it writes the config, so `mise ls --global` doesn't list a new app yet, or still shows the old
   version (tested with mise 2026.12.16).
2. Resolve each `aqua:` tool to its package. reel fetches the registry's root `registry.yaml` (cached with an ETag,
   like the sidecars) and builds a map from alias, and from `owner/repo`, to the package. A name the registry
   doesn't list is ignored: it isn't a reel app. If the same package is installed under both its short and its long
   name, reel integrates only the short one and `reel doctor` reports the duplicate.
3. For every resolved package, look up `pkgs/<owner>/<repo>/reel.toml`. Sidecars are fetched from
   `https://raw.githubusercontent.com/uxsoft/reel-registry/main/…` and cached in `~/.cache/reel/` (ETag). They are
   checked against the schema, and every path is resolved and confined to its allowed root.
   - **A `.deb`** (`linux.deb`, Linux only) is unpacked now, into the folder `deb` in the install dir. Then reel replaces the file that
     mise saved with a link to the program, so the command works and the disk space is freed. That comes last, so an
     interrupted run is simply repeated. Everything stays in the install dir, and `mise prune` removes it.
   - The package's scripts never run. They would add an apt repository and change system files.
   - reel refuses a package with paths or links that lead out of the folder, with device files, or with more than 8 GB or 200,000
     files, and drops setuid bits. The app is then skipped with an error, like one with a broken sidecar.
   - **A command** (`macos.command`, macOS only) is written now, as a script in the place of mise's link. The app itself isn't changed.
4. Desired state = the set of files to place for each tool's active version.
   - **Linux**:
     - Write `~/.local/share/applications/<app_id>.desktop`, with `Exec`/`TryExec` rewritten to absolute paths
       inside the mise install dir, `X-Reel-Managed=<owner>/<repo>` (the package, whatever name mise uses), and `X-Reel-Version=<v>`. The file is
       checked with `desktop-file-validate` when it is available. An error there is only a warning, because the registry's
       CI already blocks invalid files and an old validator may not know newer keys.
     - The program in `Exec` and `TryExec` has to be an executable file in the install dir, otherwise the app is skipped
       with an error. This also covers `[Desktop Action *]` groups. A leading `env NAME=value` is kept.
     - `DBusActivatable` is dropped. reel installs no D-Bus service files, so such a launcher would do nothing.
     - Icons go to `~/.local/share/icons/hicolor/<size>/apps/<name>.<ext>`.
     - Afterwards run `update-desktop-database ~/.local/share/applications` and, only if the folder already has an
       `icon-theme.cache`, `gtk-update-icon-cache -f -t ~/.local/share/icons/hicolor`. Missing tools are fine, and
       failures only produce a warning. reel never creates that cache, because GTK would then miss icons that other
       programs add without updating it. reel also updates the modification time of the `hicolor` folder, so desktops notice new icons without
       the cache tool.
     - Icons are placed before launchers, because COSMIC remembers for a few seconds that an icon wasn't found.
     - COSMIC's programs look for icon folders only once, after they start. If `~/.local/share/icons/hicolor` is new, the
       icons appear only after the next login, and reel says so (tested with COSMIC's icon library, December 2026).
   - **macOS**:
     - Copy the `.app` to `~/Applications/<CFBundleName>.app` with `ditto` (a copy, because Launchpad and Spotlight ignore
       symlinks). If `CFBundleName` is missing or can't be a file name, the copy keeps the name it has in the archive,
       always with `.app` at the end. If only the capitalisation changes, that is a replacement like any other.
     - `Info.plist` must have a `CFBundleIdentifier` and a `CFBundleExecutable`, otherwise the app is skipped with an error:
       without an ID, reel couldn't recognise the app later. The program must be inside the bundle.
     - The bundle hash covers `Info.plist`, the main program and `_CodeSignature/CodeResources`, which lists the hashes of
       all other signed files. Hashing every file would be slow for an app that brings its own Chromium. Without `CodeResources`,
       reel does hash every file.
     - Leave out the link that mise adds next to a program when a recipe renames it (SteamInRust:
       `steam-in-rust` → `steam-rs`). A signed bundle may not contain added files, so with the link the signature is invalid.
       reel removes only links to files in the app that `CodeResources` doesn't list, and only from its copy. Apps and
       frameworks inside the app have their own `CodeResources`, which counts there. The main program always stays.
     - Afterwards touch the bundle and register it with LaunchServices (`lsregister -f`). Spotlight indexes the app by itself.
     - Removal first moves the bundle to a hidden folder and then deletes it, so a crash can't leave half an app that reel no
       longer recognises.
     - Each sync first deletes the hidden `.reel-*` folders that an interrupted one left in `~/Applications`. If such a
       folder holds the previous version of an app and nothing is in its place, reel puts it back. If something else is
       there, reel keeps the folder and warns.
     - A running app isn't closed for an upgrade. The user has to restart it to get the new version.
     - An app in `/Applications` is none of reel's business. If the user has the same app there, Spotlight shows both.
     - macOS may stop a terminal from replacing or deleting apps signed by a developer, until the user allows it under System
       Settings → Privacy & Security → App Management. reel's error message says so.
     - reel leaves upstream signatures and the quarantine flag (`com.apple.quarantine`) as they are, see below.
5. Compare with `~/.local/state/reel/owned.json` (each record: path, the managed folder it is in, sha256 or bundle hash, tool, version, and for an `.app`
   its bundle ID, `CFBundleIdentifier`, and the `CFBundleShortVersionString` of mise's copy):
   - Place missing or outdated files. A file that was changed by hand is overwritten while its app is installed. **Never overwrite a path that isn't in `owned.json`**: print a warning and
     skip it.
   - Remove owned files whose tool is no longer installed, or that the current version no longer needs. If the
     file was changed by hand (hash mismatch), keep it and its record, and warn. A reinstall takes it over again.
   - After a change of `XDG_DATA_HOME`, files move to the new folder. The record names the folder a file was placed in, so
     reel may still remove it there.
   - If the tool is installed but its registry entry or sidecar can't be read, is invalid or is gone, keep its files and
     warn. Being offline never removes a launcher.
   - A `postinstall` hook doesn't remove files of a tool that is only missing from the list. Another `mise use -g` may be
     running that hasn't written its config yet. The next `postuninstall` hook or manual sync removes them.
   - If two packages want the same path, the current owner keeps it, otherwise the first by package name. Warn.
   - An owned `.app` whose hash doesn't match may have updated itself (§9), so for bundles the bundle ID decides, not the
     hash:
     - **Same bundle ID, tool removed:** remove it. It's still the app reel placed, and a bundle holds no user data.
     - **Same bundle ID, tool still installed:** if it updated itself, leave it, because a downgrade could break the app's
       data, and the app would only update again. `reel doctor` reports it. It counts as updated if its hash isn't one reel
       placed and its `CFBundleShortVersionString` is newer than that of mise's copy (not mise's version, because upstreams
       don't always keep the two in step). Otherwise replace it with mise's copy, even with an older one after a yank.
     - **Another package takes over the path:** replace the app.
     - **Another bundle ID, or none that can be read:** it's not our app any more. Keep it and warn.
6. Write `owned.json` atomically (temp file + rename) under a lock file, because mise may run hooks for several
   tools at once. The lock covers the whole sync, including step 1, so the last hook sees the final state. New files are
   recorded before they are placed, and for replaced files the record holds the old and the new hash until the file is
   written, so reel still knows them after a crash. Bundles are copied to a temporary folder and renamed, so a failed copy
   leaves nothing behind.

The sync is a full reconciliation, so a missed hook is fixed on the next run or by running `reel desktop sync` by hand.
`MISE_INSTALLED_TOOLS` only adds to the inventory. It doesn't say whether a tool was installed globally, so an app that
only a project uses gets a launcher too, until the next sync.

#### Quarantine and Gatekeeper

Measured on 25 December 2026 on GitHub's arm64 runners with macOS 15.8.3 and 26.7.3 and mise 2026.12.16. Both versions
decided the same way.

- **mise sets no quarantine flag.** None of its installs had any extended attribute, whether the archive was a zip
  (disktree), a tar.gz (girard) or a dmg (SteamInRust). `ditto` copies the flag if there is one, so reel's copies have none
  either.
- **All three seed apps are signed ad hoc**, without a developer's identity. For comparison, Rectangle 2.0.7 was
  tested: it has a Developer ID signature and is notarized.

| App | `spctl --assess` | Opened without the flag | Opened with the flag set by hand |
|---|---|---|---|
| Developer ID, notarized | accepted | starts | asks "Are you sure you want to open it?" |
| Ad hoc | rejected | starts | "Not Opened": the dialog offers only Done and Move to Trash |
| Ad hoc, with mise's link in the bundle | rejected, "a sealed resource is missing or invalid" | starts | macOS 26: "is damaged and can't be opened" |

- **So Gatekeeper doesn't check apps installed this way**, not even one with an invalid signature. That is the trade-off of
  this design: the registry's scans and mise's checksums take the place of notarization, and an app starts even if
  `spctl` rejects it.
- **reel never removes the flag.** If an app has one, something else put it there, and macOS should then ask the user.
- The runners had System Integrity Protection switched off. Whether a normal Mac behaves the same is checked by hand with
  disktree.
- Not measured: an app signed with a Developer ID but not notarized, the App Management permission, and privacy permissions such
  as Full Disk Access. macOS ties those to the signature, and an ad-hoc signature changes with every version, so users
  probably have to grant them again after an upgrade.

### 8.3 Implementation
- Rust 2024, single binary. Crates: `clap`, `serde`, `serde_json`, `toml`, `toml_edit`, `jiff` (durations, like mise), `reqwest` (rustls, blocking),
  `tar`, `flate2`, `lzma-rust2`, `ruzstd` (`.deb` packages), `sha2`, `anyhow`, `fs4` (lock), `tempfile`, `semver`, `serde-saphyr` (YAML), `plist` (reading `Info.plist` on macOS).
- `~/.cache`, `~/.local/state` and `~/.config` are used on macOS too (or the XDG variables), so not the `directories` crate.
- `ci.yml` runs the tests on Ubuntu and on two macOS versions (arm64). On macOS it also installs, starts and removes disktree with the
  real mise and reel-registry (`tests/macos-e2e.sh`).
- `e2e.yml` runs `tests/e2e.sh` in `ubuntu:22.04` and `archlinux` containers and on `macos-15`: bootstrap, install, upgrade,
  removal, an unapproved version, one app under two names, and mise without reel-registry. It uses the registry in
  `tests/fixtures/registry`, so approvals in the real one don't change the result. Every week it also follows the README with the
  real reel-registry. What needs a desktop session is checked by hand (`docs/manual-desktop-test.md`).
- `REEL_REGISTRY` (a URL or a local path) replaces the registry, for tests.
- No network access except fetching `registry.yaml`, the sidecars and the files they name. If the server is briefly
  unavailable (such as status 503), reel uses its cached copy, or tries again up to 3 times per run for files without one. No script execution. Paths are canonicalized and confined.
- **Releases.** Pushing a tag `v<version>` starts `release.yml`. It builds `x86_64-unknown-linux-gnu` (on `ubuntu-22.04`, so
  glibc 2.35) and `aarch64-apple-darwin` (on `macos-15`, signed ad hoc by the linker). The build jobs can only read. A separate
  job writes `SHA256SUMS`, attests every archive and publishes the release. The archives are
  `reel-<version>-<target>.tar.gz`, with `reel`, `README.md` and `LICENSE` in a folder of the same name.
- **In reel-registry** it is `pkgs/uxsoft/reel/registry.yaml`, with `github_artifact_attestations.signer_workflow` set to
  `release.yml`. The attestation is in reel's own repo, so mise verifies it (unlike those of gap builds, §6). There is no `reel.toml`,
  because reel isn't a desktop app. Later versions go through the same scan gate as every other app. The first one, v0.1.0,
  wasn't scanned (§7.3).

## 9. Security model

The chain from upstream to the user's desktop:

1. **Registry review**: each recipe is a human-merged PR, and that review is all that covers its first version, unless it was
   scanned by hand, as for mc-rs (§7.3). After that, only the bot adds versions to the allow-list, and only after the scans pass.
2. **Registry scans** (section 7): malware (VirusTotal, ClamAV, YARA) and a smoke install. Dependency CVEs and repo health
   are recorded, but don't block.
3. **Allow-list**: mise can resolve only approved versions: the first one in a recipe (§7.3), and scanned ones after it. Newer
   upstream releases fail closed.
4. **Integrity on the client**: mise checks the checksum from the recipe and records it in `mise.lock`. A later
   install from the lockfile must match it.
5. **Provenance**: upstream attestations, cosign and SLSA are verified when present. Gap builds come from a recorded commit
   SHA on GitHub-hosted runners and carry build provenance attestations.
6. **Least privilege on the client**: per-user install, no sudo. The helper runs no scripts, confines its paths, and
   touches only files it owns.
7. **Trust boundaries**: mise only runs hooks from trusted configs. The global config is trusted by default. Adding
   `aqua.registries` means trusting reel-registry, just as using mise means trusting its bundled registry.

Not covered:
- The first version in a new recipe, if nobody scanned it by hand (§7.3). That applies to the three seed apps and reel.
- What an app does at runtime (no sandbox), a compromised upstream that passes every scan, and trust in GitHub itself.
- An upstream that replaces the files of a release after its approval, together with the checksum file. The registry can't
  pin the scanned sha256, so only an existing `mise.lock` notices. Upstreams can prevent it with immutable releases.
- **What an app downloads later.** spool, for example, downloads toolchains from its upstream's releases and checks them against the
  SHA-256 there. The registry scans only spool itself, and not its dependencies for advisories (§7.2). Blood downloads other versions
  of its compiler with `blood update`, or after asking, when a project pins one. Those aren't scanned either.
- **Vendors' own servers.** For Claude and Codex, the watcher trusts the vendor's apt signing key, which is pinned in the recipe.
  The macOS feeds aren't signed as a whole, so there the scan checks that Apple's signature names the vendor's team.
  Their source is closed, so nothing checks their dependencies.
- **Builds by a third party.** Ghostty's Linux AppImage comes from a community project, without an attestation or a signature. So its
  users also trust that project. The scan checks the file for malware, but not that it was built from Ghostty's source.
- **An app that updates itself.** Claude and Codex do this on macOS, but not on Linux. Ghostty can do it on macOS too, unless its
  config has `auto-update = off`. On macOS, SteamInRust, for example, downloads new releases from upstream and installs them at the next
  start, by default and without waiting for our scan. mise keeps showing the old version. On Linux it only announces them.
  The sync recognises such an app by its bundle ID, so it still goes away when the user removes it (§8.2, step 5).

## 10. Known limits and open questions

- **`latest` lags** behind upstream by the length of the scan pipeline (target under an hour), and by at least 24 hours in
  total: mise's `minimum_release_age` hides younger releases by default (tested with mise 2026.12.16). An approved version can be
  installed sooner by naming it exactly.
- **mise caches the registry** for a week by default (`aqua.registry_cache_ttl`), so approvals and yanks would reach users that
  late. `reel setup` sets it to an hour, for all downloaded aqua registries, and `reel doctor` warns if it is longer. reel
  0.1.0 doesn't set it yet.
- **mise doesn't verify the attestations of gap builds.** It ignores `github_artifact_attestations.repository` (§6), so on the
  client only the checksum protects them. Fixing that needs a change in mise.
- **AppArmor on Ubuntu.** Since 23.10, Ubuntu lets only programs with an AppArmor profile create user namespaces, which the sandbox of
  Chromium-based apps needs. The vendors' packages bring a profile or a setuid helper for `/usr`, and neither works in a home folder. reel can't fix that
  without `sudo`, and doesn't switch the sandbox off. `reel doctor` warns, and the README has a profile to install once.
- **Libraries of a `.deb`** aren't installed, as reel ignores the package's dependencies. The README lists them.
- **Hooks during `mise prune`**: the global `postuninstall` hook fires on prune, on Linux and macOS. `e2e.yml` keeps checking this:
  after `mise prune` it runs no sync by hand, and the app's files must be gone. So no fallback is needed.
- **Running apps**: `mise prune` keeps a version that is still running, and runs no hook if it removes nothing. The launcher
  then stays until the app is closed and `mise prune` runs again, or until `reel desktop sync` (tested with mise 2026.12.16).
- **Old versions after an upgrade**: `mise upgrade` keeps the replaced version for 24 hours (`upgrade.prune_after`). The launcher
  already points to the new one.
- **Not tested in a real desktop session**: GNOME and KDE, and on COSMIC the removal of an app and icons after a new login. On
  COSMIC, the seed apps showed up with their icons and started (`docs/manual-desktop-test.md`). CI proves that the files
  are removed, but not that the desktop drops the launcher at once.
- **`.dmg` extraction**: aqua uses `hdiutil`, which macOS 27 deprecates (aqua issue #5384, PR #5385 switches to
  `diskutil`). We track it.
- **Registry visibility**: mise searches `aqua.registries` before its bundled registry, so a reel recipe overrides
  any upstream aqua recipe with the same `owner/repo`. This is what we want for apps we support, but the registry
  must not replace the recipes of unrelated CLI tools. So it lists desktop apps, and of terminal programs only
  our own. So far those are reel, mc-rs and spool. Blood, a programming language, is the one deliberate exception. mise can
  install it without us (`mise use blood`), but not limited to scanned versions. `aqua:blood` adds the scan and the allow-list.
- **Command names**: a recipe's command can hide another program of the same name, because mise puts its folders first in
  `PATH`. mc-rs does this on purpose: `mc` is also the command of Midnight Commander and the MinIO client. A recipe should
  take a well-known command only if that is a deliberate choice, and the README has to say so.
- **Upstreams that delete old releases**: uxsoft/rattle keeps only its newest 30 releases of spool, and makes one on every push. An
  approved version that upstream deleted stays on the allow-list, but can't be installed any more, also not from a `mise.lock`.
  If scans stay blocked for 30 releases, no approved version is left to install. That can take only about four days: from 23 to
  26 December 2026, upstream had about 7 merges a day.
- **glibc only**: musl distros (Alpine, Void-musl) aren't supported.

## 11. Future work

- A sandbox: bubblewrap or landlock profiles in `reel.toml`, which reel would put in the `.desktop` `Exec` line.
- Scanning the first version of a new app automatically, instead of by hand (§7.3): the recipe starts with an empty
  allow-list, and the watcher proposes the first version. Today `watch.py` and the lint policy accept an empty list only when a version was yanked.
- A human review gate for version bumps whose file layout changes (new binaries, new desktop actions).
- Encouraging upstreams to publish attestations and Linux builds, so gap builds can be retired.
- linux-arm64, musl targets, Windows (`.lnk` and Start menu).
- Third-party registries that use the same sidecar format.

## 12. Work breakdown

The work is tracked as Backlog tickets:
1. reel-registry setup: layout, the 3 seed recipes and sidecars, lint and schema CI, user setup docs.
2. Registry CI: an upstream release watcher that opens version-bump PRs.
3. Registry CI: the scan pipeline, scan records, the allow-list generator, auto-merge, yanking.
4. Registry CI: gap builds (SteamInRust linux-x64), attestations, recipe overrides.
5. reel helper core: reading the mise inventory, fetching sidecars, ownership state, `setup`, `doctor`, `list`.
6. reel helper: Linux desktop integration.
7. reel helper: macOS `.app` integration.
8. reel release pipeline and its registry entry.
9. End-to-end tests on Ubuntu, Arch and macOS.
