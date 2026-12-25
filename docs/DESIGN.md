# reel: GitHub desktop apps through mise and our own aqua registry

Status: proposal, 2026-12-24.

reel lets you install third-party desktop apps from GitHub the way mise installs CLI tools. You list them in a config
file, and launchers and icons appear and disappear with them. We write two things ourselves:

1. **`uxsoft/reel-registry`**: an aqua registry with one recipe per app. Its CI scans every upstream
   version before mise can install it, and builds the platforms upstream doesn't ship.
2. **`reel`**: a small Rust helper (this repo). A global mise hook calls it after every install and uninstall. It creates or
   removes the desktop integration: `.desktop` files and icons on Linux, and the `.app` in `~/Applications` on macOS.

mise does everything else: resolving versions, downloading, verifying signatures, extracting, versioned installs, the
lockfile, and removal.

---

## 1. Goals and non-goals

**Goals**
- Declarative installs. Adding an app to the config installs it. Removing it and running `mise prune` uninstalls
  it, including its launcher and icons.
- Desktop apps with icons on Ubuntu, Arch and macOS. Targets: `linux-x64`, `linux-arm64`, `macos-arm64`.
- Building as little as possible. We use upstream release files whenever they exist, and build only the missing
  platforms.
- Security: integrity and provenance checks on the client, malware and vulnerability scanning in the registry, and
  an allow-list so only scanned versions can be installed.
- Per-user installs, with no sudo.

**Non-goals**
- Our own download and install engine (mise already has one).
- A wrapper CLI over mise.
- Windows.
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
mise prune                                 # uninstall; the hook removes the launcher and icon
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

| App | linux-x64 | linux-arm64 | macos-arm64 | Desktop assets |
|---|---|---|---|---|
| tobi/disktree 0.11.0 | upstream tar.gz | upstream tar.gz | upstream zip (`disktree.app`) | `disktree.desktop.in` + `disktree.svg` in the archive |
| uxsoft/girard-rs 0.1.66 | upstream tar.gz (`bin/ lib/ share/`) | **registry build** | upstream tar.gz (`Girard.app`) | `share/applications/dev.uxsoft.Girard.desktop`, hicolor icons |
| madonchik123/SteamInRust 0.24.1 | **registry build** | **registry build** | upstream dmg | macOS: in the .app. Linux: the registry supplies a `.desktop` file + icon from upstream `assets/icon-256.png` |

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
│   ├── madonchik123/SteamInRust/build.sh   # gap builds: linux-x64, linux-arm64
│   └── uxsoft/girard-rs/build.sh           # gap build: linux-arm64
├── candidates/<owner>/<repo>/<version>.json  # a version being checked, added by watch.yml's PR (§7.1)
├── scans/<owner>/<repo>/<version>.json     # scan records, one per approved version (§7.2)
├── schema/                           # JSON Schemas: reel.toml, candidates/, scans/, build.json (and samples that test them)
├── policy/                           # conftest policies for lint: aqua's, plus reel's aliases and allow-list
│                                     # yara-ignore.txt: YARA rules with known false positives
├── scripts/                          # watch.py, scan.py + smoke.sh, approve.py, yank.py, allowlist.py (with tests),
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

Until CI approves a new upstream release, usually within about an hour, `latest` resolves to the previous approved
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
    supported_envs: [linux/amd64, linux/arm64, darwin/arm64]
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

### 5.3 Example: `pkgs/uxsoft/girard-rs/registry.yaml` (upstream + linux-arm64 gap build)

```yaml
packages:
  - type: github_release
    repo_owner: uxsoft
    repo_name: girard-rs
    aliases:
      - name: girard              # mise use -g aqua:girard
    description: Desktop agent orchestrator for coding agents
    supported_envs: [linux/amd64, linux/arm64, darwin/arm64]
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
      - goos: linux
        goarch: arm64
        # Upstream has no linux-arm64 build, so use the reel-registry gap build.
        type: http
        url: https://github.com/uxsoft/reel-registry/releases/download/girard-rs-v{{trimV .Version}}/girard-{{trimV .Version}}-linux-arm64.tar.gz
        checksum:
          type: http
          url: https://github.com/uxsoft/reel-registry/releases/download/girard-rs-v{{trimV .Version}}/SHA256SUMS
          algorithm: sha256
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

### 5.4 Example: `pkgs/madonchik123/SteamInRust/registry.yaml` (dmg on macOS, gap builds on Linux)

```yaml
packages:
  - type: github_release
    repo_owner: madonchik123
    repo_name: SteamInRust
    aliases:
      - name: steam-in-rust       # mise use -g aqua:steam-in-rust
    description: The Steam desktop client, rewritten in Rust
    supported_envs: [linux/amd64, linux/arm64, darwin/arm64]
    # macOS: upstream dmg
    asset: SteamInRust-{{trimV .Version}}-macos.dmg
    format: dmg
    checksum:
      type: github_release
      asset: SHA256SUMS-macos.txt
      algorithm: sha256
    files:
      - name: steam-in-rust
        src: SteamInRust.app/Contents/MacOS/SteamInRust   # confirm the exact names in ticket 1
    overrides:
      - goos: linux
        # Upstream has no Linux builds, so use reel-registry gap builds (x86_64 + aarch64).
        type: http
        url: https://github.com/uxsoft/reel-registry/releases/download/SteamInRust-v{{trimV .Version}}/steam-in-rust-{{trimV .Version}}-linux-{{.Arch}}.tar.gz
        format: tar.gz
        replacements: {amd64: x86_64, arm64: aarch64}
        checksum:
          type: http
          url: https://github.com/uxsoft/reel-registry/releases/download/SteamInRust-v{{trimV .Version}}/SHA256SUMS
          algorithm: sha256
        files:
          - name: steam-in-rust
            src: steam-in-rust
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

### 5.5 Sidecar schema (`reel.toml`)

| Key | Meaning |
|---|---|
| `app_id` | Base name for the `.desktop` file and the icon. Must match `^[A-Za-z0-9._-]+$`. |
| `linux.desktop.file` | Path in the install dir of a ready `.desktop` file. |
| `linux.desktop.template` + `substitute` | Path in the install dir of a template with `@KEY@` placeholders. |
| `linux.desktop.registry_file` | A file in the registry next to the sidecar. |
| `linux.desktop.exec` | Overrides the program path in `Exec`/`TryExec` (arguments such as `%f` are kept). |
| `linux.icons[]` | `{src \| registry_file, size, name}`. `size` is `scalable` or `NxN`. |
| `linux.icon_tree` | A hicolor-style tree to copy as is. |
| `macos.app` | Path in the install dir of the `.app` bundle. |
| `scan.version_args` | Arguments that make the program print something and exit with 0 without opening a window, e.g. `["--version"]`. The smoke test starts the program with them (§7.2). The reel helper ignores `[scan]`. |
| `watch.prerelease` | `true` lets the release watcher propose upstream pre-releases (§7.1). The reel helper ignores `[watch]`. |

Variables: `{version}` (without the `v`), `{arch}` (`x86_64`/`aarch64`), `{install_dir}` (the mise install path).
Every resolved path must stay inside the install dir, or inside the sidecar's own registry folder. There are no
scripts and no URLs.

## 6. Gap builds

A gap build is our own build of a platform that upstream doesn't ship.

- `builds/<owner>/<repo>/build.sh` gets `VERSION`, `TARGET` and `OUT_DIR`. It builds from the upstream checkout and
  writes one archive per target. The file layout must match the recipe's `files` and `reel.toml` paths.
- `build.yml` is started by `watch.yml` when a new version appears, or by hand. Its steps:
  1. Check out the `commit` from the candidate file (§7.1). The watcher resolved the tag once, and build and scan never
     resolve it again, so they, the PR and the lockfile scan all refer to the same source even if upstream moves the tag.
     Only a build started by hand for a version without a candidate file resolves the tag itself, once, at the start.
  2. Build on **native runners**: `ubuntu-22.04` (x64, glibc 2.35 baseline, so it runs on Ubuntu 22.04+ and current
     Arch), `ubuntu-24.04-arm` (arm64), and `macos-15` (only if the macOS build is missing). Toolchains come from
     the upstream `rust-toolchain.toml` / `Cargo.lock` (`cargo build --locked --release`).
  3. macOS: ad-hoc sign (`codesign --force --deep -s -`), because Apple silicon refuses unsigned arm64 code.
  4. Write `SHA256SUMS` and attest every archive with `actions/attest-build-provenance`.
  5. Publish to the reel-registry release `<repo>-v<version>` (for example `girard-rs-v0.1.67`), with a `build.json`
     that names the upstream `commit` and the sha256 of every archive (`schema/build.schema.json`). The rules below keep a scan from passing on one
     archive while users get another:
     - If the release already has a `build.json` for this commit that covers every gap platform, do nothing.
     - If it is for another commit (upstream moved the tag), delete `build.json` first, replace the archives, and upload
       the new `build.json` last.
     - Never change the release of an approved version.
- Recipes that need system libraries for the build (GPUI: `libxkbcommon`, `libvulkan`, `libwayland`, and others) list
  them at the top of `build.sh`. If a platform can't be built (for example girard's CEF on arm64), the recipe drops
  it from `supported_envs` and says why in a comment.
- Open question for ticket 4: can aqua `overrides` carry `github_artifact_attestations`? If yes, our build workflow
  becomes the attestation's `signer_workflow`. If no, the checksum file from our release covers integrity, and anyone
  can check provenance with `gh attestation verify --repo uxsoft/reel-registry <file>`.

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
                     │     └ smoke test: `mise install` + start check in ubuntu:22.04 (x64, arm64) and
                     │        archlinux containers, and on macos-15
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

- **Which version.** The highest semver release above the newest approved one, ignoring drafts, yanked and rejected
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
  commit. `build.yml` and `scan.yml` take one input, `candidate` (the path of the JSON file).
- **Scan and approve use the right gap build.** Build and scan start at the same time, and after a tag move the release
  of the previous build already exists. So scan waits until the release's `build.json` (§6) names the candidate's
  `commit`, checks every archive against its digests, and records those digests. `approve.yml` merges only if the
  release still has the recorded digests and the PR's head commit is the one that was scanned.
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

- **Failing closed.** A blocking check that didn't run counts as failed. ClamAV and YARA first have to detect a test file.
- **CVEs only warn.** Most findings are in dependencies whose vulnerable code an app may never reach, and the fix is often a
  major version away. Blocking would keep users on older versions, which usually have the same problem.
- **Start check.** With `scan.version_args` the program is started. Without it, the check covers the architecture and the
  glibc version (Linux) or the code signature (macOS). `reel desktop sync` isn't part of it: the end-to-end tests cover it.
- **Isolation.** The smoke test runs the app, so it comes last and gets no secrets. Results travel as job outputs, which
  the app can't change. Only one job sees the VirusTotal key, and only `approve.yml` can write to the repository.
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

- **New recipes** arrive as normal PRs, run the same checks, and need a maintainer to merge them.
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
| `reel setup` | Adds `aqua.registries` + hooks to the global mise config (`toml_edit`). Does nothing if they're already there. |
| `reel doctor` | Checks: registry configured, hooks present, config trusted (`mise trust --show`), `~/.local/bin` on PATH, desktop cache tools present, orphaned entries, and the same app configured under both its short and long name (`aqua:disktree` and `aqua:tobi/disktree`). |
| `reel list` | Lists the desktop entries and apps reel manages, and which tool each belongs to. |

### 8.2 `reel desktop sync` algorithm
1. `mise ls --global --installed --json`: for every tool, get the tool name, the active version and the install
   path. With short names the tool name is `aqua:disktree`, not `aqua:tobi/disktree`.
2. Resolve each `aqua:` tool to its package. reel fetches the registry's root `registry.yaml` (cached with an ETag,
   like the sidecars) and builds a map from alias, and from `owner/repo`, to the package. A name the registry
   doesn't list is ignored: it isn't a reel app. If the same package is installed under both its short and its long
   name, reel integrates only the short one and `reel doctor` reports the duplicate.
3. For every resolved package, look up `pkgs/<owner>/<repo>/reel.toml`. Sidecars are fetched from
   `https://raw.githubusercontent.com/uxsoft/reel-registry/main/…` and cached in `~/.cache/reel/` (ETag). They are
   checked against the schema, and every path is resolved and confined to its allowed root.
4. Desired state = the set of files to place for each tool's active version.
   - **Linux**:
     - Write `~/.local/share/applications/<app_id>.desktop`, with `Exec`/`TryExec` rewritten to absolute paths
       inside the mise install dir, `X-Reel-Managed=<owner>/<repo>` (the package, whatever name mise uses), and `X-Reel-Version=<v>`. The file is
       checked with `desktop-file-validate` when it is available.
     - Icons go to `~/.local/share/icons/hicolor/<size>/apps/<name>.<ext>`.
     - Afterwards run `update-desktop-database ~/.local/share/applications` and
       `gtk-update-icon-cache -f -t ~/.local/share/icons/hicolor` if they exist. Failures there only produce a
       warning.
   - **macOS**:
     - Copy the `.app` to `~/Applications/<Name>.app` with `ditto` (a copy, because Launchpad and Spotlight ignore
       symlinks). Then touch the bundle so LaunchServices notices it.
     - Upstream signatures are kept as they are. mise downloads over HTTPS without the quarantine flag, so
       Gatekeeper doesn't prompt for apps installed this way. The doc states this trust trade-off: the registry's
       scans take the place of notarization.
5. Compare with `~/.local/state/reel/owned.json` (each record: path, sha256 or bundle hash, tool, version):
   - Place missing or outdated files. **Never overwrite a path that isn't in `owned.json`**: print a warning and
     skip it.
   - Remove owned files whose tool is no longer installed, or that the current version no longer needs. If the
     file was changed by hand (hash mismatch), keep it and warn.
6. Write `owned.json` atomically (temp file + rename) under a lock file, because mise may run hooks for several
   tools at once.

The sync is a full reconciliation and doesn't depend on `MISE_INSTALLED_TOOLS`, so a missed hook is fixed on the
next run or by running `reel desktop sync` by hand.

### 8.3 Implementation
- Rust 2024, single binary. Crates: `clap`, `serde`, `serde_json`, `toml`, `toml_edit`, `reqwest` (rustls, blocking),
  `sha2`, `directories`, `anyhow`, `fs4` (lock), `plist` (macOS, reading `CFBundleName`).
- No network access except fetching sidecars. No script execution. Paths are canonicalized and confined.
- Released by this repo's GitHub Actions for `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` and
  `aarch64-apple-darwin`, with `SHA256SUMS` and build provenance attestations, and listed in reel-registry as
  `pkgs/uxsoft/reel/registry.yaml` with `github_artifact_attestations.signer_workflow` set. Its versions go through
  the same scan gate as every other app.

## 9. Security model

The chain from upstream to the user's desktop:

1. **Registry review**: each recipe is a human-merged PR. Only the bot edits version constraints, and only after the scans
   pass.
2. **Registry scans** (section 7): malware (VirusTotal, ClamAV, YARA) and a smoke install. Dependency CVEs and repo health
   are recorded, but don't block.
3. **Allow-list**: mise can resolve only scanned versions. Newer upstream releases fail closed.
4. **Integrity on the client**: mise checks the checksum from the recipe and records it in `mise.lock`. A later
   install from the lockfile must match it.
5. **Provenance**: upstream attestations, cosign and SLSA are verified when present. Gap builds come from a recorded commit
   SHA on GitHub-hosted runners and carry build provenance attestations.
6. **Least privilege on the client**: per-user install, no sudo. The helper runs no scripts, confines its paths, and
   touches only files it owns.
7. **Trust boundaries**: mise only runs hooks from trusted configs. The global config is trusted by default. Adding
   `aqua.registries` means trusting reel-registry, just as using mise means trusting its bundled registry.

Not covered:
- What an app does at runtime (no sandbox), a compromised upstream that passes every scan, and trust in GitHub itself.
- An upstream that replaces the files of a release after its approval, together with the checksum file. The registry can't
  pin the scanned sha256, so only an existing `mise.lock` notices. Upstreams can prevent it with immutable releases.

## 10. Known limits and open questions

- **`latest` lags** behind upstream by the length of the scan pipeline (target under an hour).
- **Attestations in overrides**: open question for gap-build platforms (section 6).
- **Hooks during `mise prune`**: global `postuninstall` should fire on prune. The end-to-end tests must confirm this.
  If it doesn't, the fallback is to document `mise prune && reel desktop sync`, or to add a `reel prune` alias.
- **`.dmg` extraction**: aqua uses `hdiutil`, which macOS 27 deprecates (aqua issue #5384, PR #5385 switches to
  `diskutil`). We track it.
- **Registry visibility**: mise searches `aqua.registries` before its bundled registry, so a reel recipe overrides
  any upstream aqua recipe with the same `owner/repo`. This is what we want for apps we support, but the registry
  should list only desktop apps, so it never shadows unrelated CLI tools.
- **glibc only**: musl distros (Alpine, Void-musl) aren't supported.

## 11. Future work

- A sandbox: bubblewrap or landlock profiles in `reel.toml`, which reel would put in the `.desktop` `Exec` line.
- A human review gate for version bumps whose file layout changes (new binaries, new desktop actions).
- Encouraging upstreams to publish attestations and arm64 builds, so gap builds can be retired.
- musl targets, Windows (`.lnk` and Start menu).
- Third-party registries that use the same sidecar format.

## 12. Work breakdown

The work is tracked as Backlog tickets:
1. reel-registry setup: layout, the 3 seed recipes and sidecars, lint and schema CI, user setup docs.
2. Registry CI: an upstream release watcher that opens version-bump PRs.
3. Registry CI: the scan pipeline, scan records, the allow-list generator, auto-merge, yanking.
4. Registry CI: gap builds (SteamInRust linux-x64/arm64, girard linux-arm64), attestations, recipe overrides.
5. reel helper core: reading the mise inventory, fetching sidecars, ownership state, `setup`, `doctor`, `list`.
6. reel helper: Linux desktop integration.
7. reel helper: macOS `.app` integration.
8. reel release pipeline and its registry entry.
9. End-to-end tests on Ubuntu, Arch and macOS.
