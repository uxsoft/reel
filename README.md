# reel

Install desktop apps from GitHub by listing them in your mise config. Launchers and icons appear on Linux
(Ubuntu, Pop!_OS, Arch) and macOS, and they go away again when you remove the app.

reel doesn't install anything itself. [mise](https://mise.jdx.dev) does the downloading, verification, versioning and
removal (`mise prune`), through its `aqua:` backend. reel adds two things:

- **[reel-registry](https://github.com/uxsoft/reel-registry)** is an aqua registry of desktop apps. Its CI scans every
  upstream release before it can be installed, and builds the platforms upstream doesn't ship.
- **`reel`** is a small Rust helper that a mise hook runs. It creates and removes `.desktop` files and icons on Linux,
  and copies `.app` bundles into `~/Applications` on macOS.

```sh
mise settings add aqua.registries https://github.com/uxsoft/reel-registry
mise use -g aqua:reel && reel setup   # helper + mise hooks
mise use -g aqua:disktree             # installs the app, its launcher and its icon
```

Status: in development, and not released yet. Launchers and icons work on Linux. On macOS, `reel desktop sync` finds
the installed apps, but doesn't place any files until the macOS backend is done. See [docs/DESIGN.md](docs/DESIGN.md).

## Development

mise installs the Rust toolchain:

```sh
mise install
mise exec -- cargo test
mise exec -- cargo clippy --all-targets -- -D warnings
mise exec -- cargo fmt --check
```

Set `REEL_REGISTRY` to a URL or a local folder to use another registry.
