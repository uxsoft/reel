//! Runs `reel desktop sync` against install folders shaped like those of the seed apps.
#![cfg(target_os = "linux")]

use std::{
    collections::BTreeMap,
    env::consts::ARCH,
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

use serde_json::json;

const DISKTREE: &str = include_str!("fixtures/desktop/disktree.desktop.in");
const GIRARD: &str = include_str!("fixtures/desktop/dev.uxsoft.Girard.desktop");
const ICON: &[u8] =
    include_bytes!("fixtures/registry/pkgs/madonchik123/SteamInRust/files/steam-in-rust.png");
const TOOLS: [&str; 3] = [
    "desktop-file-validate",
    "update-desktop-database",
    "gtk-update-icon-cache",
];

/// A home folder with fake versions of mise and of the desktop's tools.
struct World {
    _temp: tempfile::TempDir,
    base: PathBuf,
    /// Set as `XDG_DATA_HOME`.
    data_home: Option<PathBuf>,
    /// Set as `XDG_CURRENT_DESKTOP`.
    desktop: &'static str,
}

struct Output {
    ok: bool,
    stdout: String,
    stderr: String,
}

/// A file's content and when it was written.
type Snapshot = BTreeMap<String, (Vec<u8>, SystemTime)>;

impl World {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let world = Self {
            data_home: Some(base.join("data")),
            desktop: "GNOME",
            base,
            _temp: temp,
        };
        world.script(
            "bin/mise",
            &format!("exec /bin/cat '{}/mise.json'", world.base.display()),
        );
        for tool in TOOLS {
            world.tool(tool, 0);
        }
        world.installed(&[]);
        world
    }

    fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        let path = self.base.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn script(&self, path: &str, body: &str) {
        self.write(path, format!("#!/bin/sh\n{body}\n"));
        fs::set_permissions(self.base.join(path), Permissions::from_mode(0o755)).unwrap();
    }

    /// A tool that logs how it was called.
    fn tool(&self, name: &str, exit_code: u8) {
        let log = self.base.join("log");
        self.script(
            &format!("bin/{name}"),
            &format!(
                "echo \"{name} $*\" >> '{}'\necho 'the reason'\nexit {exit_code}",
                log.display()
            ),
        );
    }

    /// The calls of the desktop's tools since the last time.
    fn calls(&self) -> Vec<String> {
        let log = self.base.join("log");
        let text = fs::read_to_string(&log).unwrap_or_default();
        let _ = fs::remove_file(log);
        text.lines().map(str::to_owned).collect()
    }

    fn install_dir(&self, name: &str, version: &str) -> PathBuf {
        self.base.join(format!("installs/aqua-{name}/{version}"))
    }

    fn installed(&self, tools: &[(&str, &str)]) {
        let tools: serde_json::Map<_, _> = tools
            .iter()
            .map(|(name, version)| {
                let record = json!([{
                    "version": version,
                    "install_path": self.install_dir(name, version),
                    "installed": true,
                    "active": true,
                }]);
                (format!("aqua:{name}"), record)
            })
            .collect();
        self.write("mise.json", serde_json::to_vec(&tools).unwrap());
    }

    /// Unpacks an app the way mise does. Returns the folder with its program.
    fn unpack(&self, name: &str, version: &str) -> String {
        let install = format!("installs/aqua-{name}/{version}");
        let programs = match name {
            "disktree" => {
                let top = format!("{install}/disktree-{version}-{ARCH}-linux");
                self.write(&format!("{top}/disktree.desktop.in"), DISKTREE);
                self.write(&format!("{top}/disktree.svg"), "<svg/>");
                top
            }
            "girard" => {
                let top = format!("{install}/girard-{version}-linux-{ARCH}");
                let share = format!("{top}/share");
                self.write(
                    &format!("{share}/applications/dev.uxsoft.Girard.desktop"),
                    GIRARD,
                );
                let icons = format!("{share}/icons/hicolor");
                for size in ["16x16", "512x512"] {
                    self.write(&format!("{icons}/{size}/apps/dev.uxsoft.Girard.png"), size);
                }
                self.write(&format!("{icons}/index.theme"), "[Icon Theme]");
                format!("{top}/bin")
            }
            "steam-in-rust" => install,
            _ => panic!("{name}"),
        };
        self.script(&format!("{programs}/{name}"), "");
        self.base.join(programs).to_str().unwrap().to_owned()
    }

    fn reel(&self, args: &[&str]) -> Output {
        let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/registry");
        let mut command = Command::new(env!("CARGO_BIN_EXE_reel"));
        command
            .args(args)
            .env_clear()
            .env("HOME", self.base.join("home"))
            .env("PATH", self.base.join("bin"))
            .env("XDG_CURRENT_DESKTOP", self.desktop)
            .env("REEL_REGISTRY", registry);
        if let Some(data_home) = &self.data_home {
            command.env("XDG_DATA_HOME", data_home);
        }
        fs::create_dir_all(self.base.join("home")).unwrap();
        let output = command.output().unwrap();
        Output {
            ok: output.status.success(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    /// A sync without errors. Returns the warnings.
    fn sync(&self) -> String {
        let output = self.reel(&["desktop", "sync"]);
        assert!(output.ok, "{}", output.stderr);
        output.stderr
    }

    fn data(&self) -> PathBuf {
        self.data_home
            .clone()
            .unwrap_or_else(|| self.base.join("home/.local/share"))
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.data().join(path)).unwrap()
    }

    fn snapshot(&self) -> Snapshot {
        let mut files = Snapshot::new();
        collect(&self.data(), &self.data(), &mut files);
        files
    }

    fn files(&self) -> Vec<String> {
        self.snapshot().into_keys().collect()
    }
}

fn collect(root: &Path, dir: &Path, files: &mut Snapshot) {
    for entry in fs::read_dir(dir).into_iter().flatten() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(root, &path, files);
        } else {
            let name = path.strip_prefix(root).unwrap().to_str().unwrap();
            let modified = path.metadata().unwrap().modified().unwrap();
            files.insert(name.to_owned(), (fs::read(&path).unwrap(), modified));
        }
    }
}

#[test]
fn disktree_template_and_svg() {
    let world = World::new();
    let bin = world.unpack("disktree", "0.11.0");
    world.installed(&[("disktree", "0.11.0")]);
    assert_eq!(world.sync(), "");
    assert_eq!(
        world.files(),
        [
            "applications/disktree.desktop",
            "icons/hicolor/scalable/apps/disktree.svg"
        ]
    );
    let expected = DISKTREE.replace("@BINDIR@", &bin).replace(
        "X-AppVersion=@VERSION@\n",
        "X-AppVersion=0.11.0\nX-Reel-Managed=tobi/disktree\nX-Reel-Version=0.11.0\n",
    );
    let text = world.read("applications/disktree.desktop");
    assert_eq!(text, expected);
    assert!(text.contains(&format!("\nExec={bin}/disktree %f\n")));
    assert!(text.ends_with(&format!("\nExec={bin}/disktree --disk\n")));
}

#[test]
fn girard_fhs_tree() {
    let world = World::new();
    let bin = world.unpack("girard", "0.1.66");
    world.installed(&[("girard", "0.1.66")]);
    assert_eq!(world.sync(), "");
    // Without the tree's index.theme.
    assert_eq!(
        world.files(),
        [
            "applications/dev.uxsoft.Girard.desktop",
            "icons/hicolor/16x16/apps/dev.uxsoft.Girard.png",
            "icons/hicolor/512x512/apps/dev.uxsoft.Girard.png",
        ]
    );
    assert_eq!(
        world.read("applications/dev.uxsoft.Girard.desktop"),
        GIRARD.replace("Exec=girard", &format!("Exec={bin}/girard"))
            + "X-Reel-Managed=uxsoft/girard-rs\nX-Reel-Version=0.1.66\n"
    );
    assert_eq!(
        world.read("icons/hicolor/512x512/apps/dev.uxsoft.Girard.png"),
        "512x512"
    );
}

#[test]
fn steam_in_rust_registry_files() {
    let world = World::new();
    let bin = world.unpack("steam-in-rust", "0.24.1");
    world.installed(&[("steam-in-rust", "0.24.1")]);
    assert_eq!(world.sync(), "");
    let snapshot = world.snapshot();
    assert_eq!(snapshot.len(), 2);
    assert_eq!(
        snapshot["icons/hicolor/256x256/apps/steam-in-rust.png"].0,
        ICON
    );
    let text = world.read("applications/steam-in-rust.desktop");
    for line in [
        &format!("Exec={bin}/steam-in-rust %U"),
        &format!("TryExec={bin}/steam-in-rust"),
        "Icon=steam-in-rust",
        "X-Reel-Managed=madonchik123/SteamInRust",
        "X-Reel-Version=0.24.1",
    ] {
        assert!(text.lines().any(|l| l == line), "no {line} in\n{text}");
    }
}

#[test]
fn a_second_sync_changes_nothing() {
    let world = World::new();
    let tools = [
        ("disktree", "0.11.0"),
        ("girard", "0.1.66"),
        ("steam-in-rust", "0.24.1"),
    ];
    for (name, version) in tools {
        world.unpack(name, version);
    }
    world.installed(&tools);
    world.sync();
    let data = world.data();
    let calls = world.calls();
    // No icon cache, because there was none before.
    assert_eq!(calls.len(), 4, "{calls:?}");
    assert_eq!(
        calls[3],
        format!("update-desktop-database {}/applications", data.display())
    );
    let state = world.base.join("home/.local/state/reel/owned.json");
    let (before, owned) = (world.snapshot(), fs::read(&state).unwrap());
    assert_eq!(before.len(), 7);

    let output = world.reel(&["desktop", "sync"]);
    assert!(output.ok);
    assert_eq!(output.stdout, "reel: everything is up to date\n");
    assert_eq!(output.stderr, "");
    assert_eq!(world.snapshot(), before);
    assert_eq!(fs::read(&state).unwrap(), owned);
    // Only the check of the three launchers.
    let calls = world.calls();
    assert!(calls.len() == 3 && calls.iter().all(|c| c.starts_with("desktop-file-validate")));
}

#[test]
fn upgrade_and_removal() {
    let world = World::new();
    world.unpack("disktree", "0.11.0");
    world.unpack("steam-in-rust", "0.24.1");
    world.installed(&[("disktree", "0.11.0"), ("steam-in-rust", "0.24.1")]);
    world.sync();

    let bin = world.unpack("disktree", "0.12.0");
    world.installed(&[("disktree", "0.12.0"), ("steam-in-rust", "0.24.1")]);
    assert_eq!(world.sync(), "");
    let text = world.read("applications/disktree.desktop");
    assert!(text.contains(&format!("Exec={bin}/disktree %f")));
    assert!(text.contains("X-Reel-Version=0.12.0"));
    assert!(!text.contains("0.11.0"));

    world.calls();
    let cache = "data/icons/hicolor/icon-theme.cache";
    world.write(cache, "");
    world.installed(&[("steam-in-rust", "0.24.1")]);
    assert_eq!(world.sync(), "");
    assert_eq!(
        world.files(),
        [
            "applications/steam-in-rust.desktop",
            "icons/hicolor/256x256/apps/steam-in-rust.png",
            "icons/hicolor/icon-theme.cache",
        ]
    );
    // The caches have to forget it too.
    let calls = world.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[2],
        format!(
            "gtk-update-icon-cache -f -t {}/icons/hicolor",
            world.data().display()
        )
    );
}

#[test]
fn edited_files() {
    let world = World::new();
    world.unpack("disktree", "0.11.0");
    let tools = [("disktree", "0.11.0")];
    world.installed(&tools);
    world.sync();
    let path = "applications/disktree.desktop";
    let original = world.read(path);

    // Overwritten while the app is installed.
    world.write("data/applications/disktree.desktop", "edited");
    assert_eq!(world.sync(), "");
    assert_eq!(world.read(path), original);

    // Kept once it's gone.
    world.write("data/applications/disktree.desktop", "edited");
    world.installed(&[]);
    assert!(world.sync().contains("changed by hand"));
    assert_eq!(world.files(), [path]);
    assert_eq!(world.read(path), "edited");

    world.installed(&tools);
    assert_eq!(world.sync(), "");
    assert_eq!(world.read(path), original);
}

#[test]
fn a_new_data_home() {
    let mut world = World::new();
    world.unpack("disktree", "0.11.0");
    world.installed(&[("disktree", "0.11.0")]);
    world.sync();
    let (old, files) = (world.data(), world.files());
    world.data_home = Some(world.base.join("elsewhere"));
    assert_eq!(world.sync(), "");
    assert_eq!(world.files(), files);
    let mut left = Snapshot::new();
    collect(&old, &old, &mut left);
    assert!(left.is_empty(), "{left:?}");
    let output = world.reel(&["desktop", "sync"]);
    assert_eq!(output.stdout, "reel: everything is up to date\n");
}

#[test]
fn foreign_files_stay() {
    let world = World::new();
    world.unpack("disktree", "0.11.0");
    let icon = "icons/hicolor/scalable/apps/disktree.svg";
    world.write("data/applications/disktree.desktop", "theirs");
    world.write(&format!("data/{icon}"), "theirs");
    world.write("data/applications/other.desktop", "theirs");
    for tools in [&[("disktree", "0.11.0")][..], &[]] {
        world.installed(tools);
        let warnings = world.sync();
        assert_eq!(warnings.lines().count(), 2 * tools.len(), "{warnings}");
        let snapshot = world.snapshot();
        assert_eq!(snapshot.len(), 3);
        assert!(snapshot.values().all(|(text, _)| text == b"theirs"));
    }
}

#[test]
fn the_default_data_home() {
    let mut world = World::new();
    world.data_home = None;
    world.unpack("disktree", "0.11.0");
    world.installed(&[("disktree", "0.11.0")]);
    assert_eq!(world.sync(), "");
    assert!(
        world
            .base
            .join("home/.local/share/applications/disktree.desktop")
            .is_file()
    );
    assert!(!world.base.join("data").exists());
}

#[test]
fn cosmic() {
    let mut world = World::new();
    world.desktop = "COSMIC";
    world.unpack("disktree", "0.11.0");
    world.installed(&[("disktree", "0.11.0")]);
    let output = world.reel(&["desktop", "sync"]);
    assert!(output.ok);
    // The icon is there before the launcher.
    let written: Vec<_> = output.stdout.lines().collect();
    assert!(written[0].ends_with("disktree.svg") && written[1].ends_with("disktree.desktop"));
    // COSMIC didn't know the icon folder when it started. From the next start on, it does.
    assert_eq!(output.stderr.matches("Log out and in").count(), 1);
    world.unpack("girard", "0.1.66");
    world.installed(&[("disktree", "0.11.0"), ("girard", "0.1.66")]);
    assert_eq!(world.sync(), "");
}

#[test]
fn failing_or_missing_desktop_tools() {
    let world = World::new();
    world.unpack("disktree", "0.11.0");
    world.installed(&[("disktree", "0.11.0")]);
    for tool in TOOLS {
        world.tool(tool, 1);
    }
    world.write("data/icons/hicolor/icon-theme.cache", "");
    let warnings = world.sync();
    assert_eq!(warnings.matches("reel: warning: ").count(), 3, "{warnings}");
    assert_eq!(warnings.matches("the reason").count(), 3, "{warnings}");
    assert_eq!(world.files().len(), 3);

    for tool in TOOLS {
        fs::remove_file(world.base.join("bin").join(tool)).unwrap();
    }
    world.installed(&[]);
    assert_eq!(world.sync(), "");
    assert_eq!(world.files(), ["icons/hicolor/icon-theme.cache"]);
    let doctor = world.reel(&["doctor"]).stdout;
    assert_eq!(doctor.matches("is missing. Install").count(), 3, "{doctor}");
}

#[test]
fn an_unusable_app_keeps_its_files() {
    let world = World::new();
    world.unpack("girard", "0.1.66");
    world.installed(&[("girard", "0.1.66")]);
    world.sync();
    let before = world.snapshot();

    let bin = world.unpack("girard", "0.2.0");
    fs::set_permissions(format!("{bin}/girard"), Permissions::from_mode(0o644)).unwrap();
    world.unpack("disktree", "0.11.0");
    world.installed(&[("girard", "0.2.0"), ("disktree", "0.11.0")]);
    let output = world.reel(&["desktop", "sync"]);
    assert!(!output.ok);
    assert!(
        output.stderr.contains("isn't a program"),
        "{}",
        output.stderr
    );
    let after = world.snapshot();
    assert_eq!(after.len(), 5);
    assert!(before.iter().all(|(path, file)| after[path] == *file));
}
