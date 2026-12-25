//! Runs `reel desktop sync` with signed apps shaped like the seed apps.
#![cfg(target_os = "macos")]

use std::{
    env::consts::ARCH,
    fs::{self, Permissions},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

use serde_json::json;

/// A home folder with a fake mise.
struct World {
    _temp: tempfile::TempDir,
    base: PathBuf,
}

struct Output {
    ok: bool,
    stdout: String,
    stderr: String,
}

fn command(program: &str, args: &[&str], path: &Path) -> bool {
    let output = Command::new(program).args(args).arg(path).output().unwrap();
    eprintln!("{}", String::from_utf8_lossy(&output.stderr));
    output.status.success()
}

fn is_signed(app: &Path) -> bool {
    command(
        "/usr/bin/codesign",
        &["--verify", "--deep", "--strict"],
        app,
    )
}

/// An app with an ad-hoc signature.
fn write_app(app: &Path, name: &str, id: &str, program: &str, version: &str) {
    let _ = fs::remove_dir_all(app);
    fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    fs::create_dir_all(app.join("Contents/Resources")).unwrap();
    fs::write(app.join("Contents/Resources/data"), version).unwrap();
    // Any program will do. It never runs.
    fs::copy(
        env!("CARGO_BIN_EXE_reel"),
        app.join("Contents/MacOS").join(program),
    )
    .unwrap();
    let info = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<plist version=\"1.0\"><dict>
<key>CFBundleName</key><string>{name}</string>
<key>CFBundleIdentifier</key><string>{id}</string>
<key>CFBundleExecutable</key><string>{program}</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
</dict></plist>"
    );
    fs::write(app.join("Contents/Info.plist"), info).unwrap();
    assert!(command(
        "/usr/bin/codesign",
        &["--force", "--sign", "-"],
        app
    ));
}

impl World {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let world = Self { base, _temp: temp };
        fs::create_dir_all(world.base.join("bin")).unwrap();
        fs::create_dir_all(world.base.join("home")).unwrap();
        let mise = world.base.join("bin/mise");
        let script = format!(
            "#!/bin/sh\nexec /bin/cat '{}/mise.json'\n",
            world.base.display()
        );
        fs::write(&mise, script).unwrap();
        fs::set_permissions(&mise, Permissions::from_mode(0o755)).unwrap();
        world.installed(&[]);
        world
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
        fs::write(
            self.base.join("mise.json"),
            serde_json::to_vec(&tools).unwrap(),
        )
        .unwrap();
    }

    /// Unpacks an app the way mise does. Returns the bundle.
    fn unpack(&self, name: &str, version: &str) -> PathBuf {
        let dir = self.install_dir(name, version);
        let (app, title, program) = match name {
            "disktree" => ("disktree.app".to_owned(), "disktree", "disktree"),
            "girard" => (
                // The runner is arm64, and upstream writes that instead of aarch64.
                format!("girard-{version}-macos-arm64/Girard.app"),
                "Girard",
                "girard",
            ),
            "steam-in-rust" => ("SteamInRust.app".to_owned(), "SteamInRust", "steam-rs"),
            _ => panic!("{name}"),
        };
        let app = dir.join(app);
        write_app(&app, title, &format!("test.{name}"), program, version);
        if name != program {
            symlink(program, app.join("Contents/MacOS").join(name)).unwrap();
        }
        app
    }

    fn reel(&self, args: &[&str]) -> Output {
        let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/registry");
        let output = Command::new(env!("CARGO_BIN_EXE_reel"))
            .args(args)
            .env_clear()
            .env("HOME", self.base.join("home"))
            .env("PATH", self.base.join("bin"))
            .env("REEL_REGISTRY", registry)
            .output()
            .unwrap();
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

    fn app(&self, name: &str) -> PathBuf {
        self.base.join("home/Applications").join(name)
    }

    /// Everything in `~/Applications`, hidden or not.
    fn apps(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.app(""))
            .into_iter()
            .flatten()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn version(&self, app: &str) -> String {
        fs::read_to_string(self.app(app).join("Contents/Resources/data")).unwrap()
    }
}

fn modified(path: &Path) -> SystemTime {
    path.metadata().unwrap().modified().unwrap()
}

#[test]
fn the_three_seed_apps() {
    assert_eq!(ARCH, "aarch64", "reel supports only Apple silicon");
    let world = World::new();
    let tools = [
        ("disktree", "0.11.0"),
        ("girard", "0.1.66"),
        ("steam-in-rust", "0.24.1"),
    ];
    let sources = tools.map(|(name, version)| world.unpack(name, version));
    world.installed(&tools);
    // The link that mise adds breaks the signature, but only in mise's copy.
    assert!(is_signed(&sources[1]) && !is_signed(&sources[2]));
    assert_eq!(world.sync(), "");
    let names = ["Girard.app", "SteamInRust.app", "disktree.app"];
    assert_eq!(world.apps(), names);
    for name in names {
        assert!(is_signed(&world.app(name)), "{name}");
    }
    assert!(sources[2].join("Contents/MacOS/steam-in-rust").is_symlink());

    let before = names.map(|name| modified(&world.app(name)));
    let output = world.reel(&["desktop", "sync"]);
    assert_eq!(output.stdout, "reel: everything is up to date\n");
    assert_eq!(output.stderr, "");
    assert_eq!(names.map(|name| modified(&world.app(name))), before);
}

#[test]
fn upgrade_and_removal() {
    let world = World::new();
    world.unpack("disktree", "0.11.0");
    world.installed(&[("disktree", "0.11.0")]);
    world.sync();
    assert_eq!(world.version("disktree.app"), "0.11.0");

    world.unpack("disktree", "0.12.0");
    world.installed(&[("disktree", "0.12.0")]);
    assert_eq!(world.sync(), "");
    assert_eq!(world.version("disktree.app"), "0.12.0");
    assert!(is_signed(&world.app("disktree.app")));
    assert_eq!(world.apps(), ["disktree.app"]);

    // After a yank, mise goes back.
    world.installed(&[("disktree", "0.11.0")]);
    assert_eq!(world.sync(), "");
    assert_eq!(world.version("disktree.app"), "0.11.0");

    write_app(&world.app("Other.app"), "Other", "test.other", "o", "1");
    world.installed(&[]);
    assert_eq!(world.sync(), "");
    assert_eq!(world.apps(), ["Other.app"]);
    assert_eq!(world.version("Other.app"), "1");
}

#[test]
fn a_new_capitalisation() {
    let world = World::new();
    world.unpack("disktree", "0.11.0");
    world.installed(&[("disktree", "0.11.0")]);
    world.sync();
    let next = world.install_dir("disktree", "0.12.0").join("disktree.app");
    write_app(&next, "Disktree", "test.disktree", "disktree", "0.12.0");
    world.installed(&[("disktree", "0.12.0")]);
    assert_eq!(world.sync(), "");
    assert_eq!(world.apps(), ["Disktree.app"]);
    assert_eq!(world.version("Disktree.app"), "0.12.0");
    let output = world.reel(&["desktop", "sync"]);
    assert_eq!(output.stdout, "reel: everything is up to date\n");
    assert_eq!(world.reel(&["list"]).stdout.lines().count(), 2);
    world.installed(&[]);
    assert_eq!(world.sync(), "");
    assert!(world.apps().is_empty());
}

/// A framework with the usual links, and a tool outside `Contents/MacOS` that mise renames.
#[test]
fn links_deep_in_a_signed_app() {
    let world = World::new();
    let app = world.unpack("disktree", "0.11.0");
    let contents = app.join("Contents");
    let framework = contents.join("Frameworks/F.framework");
    let version = framework.join("Versions/A");
    fs::create_dir_all(version.join("Resources")).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_reel"), version.join("F")).unwrap();
    fs::copy(
        contents.join("Info.plist"),
        version.join("Resources/Info.plist"),
    )
    .unwrap();
    let info = version.join("Resources/Info.plist");
    let text = fs::read_to_string(&info).unwrap();
    let text = text
        .replace("<string>disktree</string>", "<string>F</string>")
        .replace("test.disktree", "test.f")
        .replace("APPL", "FMWK");
    fs::write(&info, text).unwrap();
    symlink("A", framework.join("Versions/Current")).unwrap();
    symlink("Versions/Current/F", framework.join("F")).unwrap();
    symlink("Versions/Current/Resources", framework.join("Resources")).unwrap();
    let bin = contents.join("Resources/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("tool"), "tool").unwrap();
    symlink("tool", bin.join("own")).unwrap();
    let sign = ["--force", "--deep", "--sign", "-"];
    assert!(command("/usr/bin/codesign", &sign, &app) && is_signed(&app));
    symlink("tool", bin.join("mise-name")).unwrap();
    assert!(!is_signed(&app));

    world.installed(&[("disktree", "0.11.0")]);
    assert_eq!(world.sync(), "");
    let copy = world.app("disktree.app").join("Contents");
    assert!(is_signed(&world.app("disktree.app")));
    assert!(copy.join("Resources/bin/own").is_symlink());
    assert!(copy.join("Frameworks/F.framework/F").is_symlink());
    assert!(!copy.join("Resources/bin/mise-name").is_symlink());
}

#[test]
fn foreign_apps_stay() {
    let world = World::new();
    world.unpack("disktree", "0.11.0");
    // Even the same app, if the user put it there.
    let app = world.app("disktree.app");
    write_app(&app, "disktree", "test.disktree", "disktree", "0.1");
    let before = modified(&app);
    for tools in [&[("disktree", "0.11.0")][..], &[]] {
        world.installed(tools);
        assert_eq!(world.sync().lines().count(), tools.len());
        assert_eq!(world.version("disktree.app"), "0.1");
        assert_eq!(modified(&app), before);
    }
}

#[test]
fn an_app_that_updated_itself() {
    let world = World::new();
    world.unpack("steam-in-rust", "0.24.1");
    world.installed(&[("steam-in-rust", "0.24.1")]);
    world.sync();
    write_app(
        &world.app("SteamInRust.app"),
        "SteamInRust",
        "test.steam-in-rust",
        "steam-rs",
        "0.25.0",
    );
    assert_eq!(world.sync(), "");
    assert_eq!(world.version("SteamInRust.app"), "0.25.0");
    let doctor = world.reel(&["doctor"]).stdout;
    assert!(doctor.contains("updated itself to 0.25.0"), "{doctor}");
    world.installed(&[]);
    assert_eq!(world.sync(), "");
    assert!(world.apps().is_empty());
}

#[test]
fn another_app_took_the_place() {
    let world = World::new();
    world.unpack("disktree", "0.11.0");
    world.installed(&[("disktree", "0.11.0")]);
    world.sync();
    write_app(
        &world.app("disktree.app"),
        "disktree",
        "else",
        "disktree",
        "9",
    );
    assert!(world.sync().contains("something else has taken its place"));
    world.installed(&[]);
    assert!(world.sync().contains("isn't the app that reel placed"));
    assert_eq!(world.version("disktree.app"), "9");
}

#[test]
fn a_failed_copy_leaves_nothing_behind() {
    let world = World::new();
    let tools = [("disktree", "0.11.0")];
    let data = world
        .unpack("disktree", "0.11.0")
        .join("Contents/Resources/data");
    world.installed(&tools);
    fs::set_permissions(&data, Permissions::from_mode(0o000)).unwrap();
    let output = world.reel(&["desktop", "sync"]);
    assert!(
        !output.ok && output.stderr.contains("ditto failed"),
        "{}",
        output.stderr
    );
    assert!(world.apps().is_empty());

    fs::set_permissions(&data, Permissions::from_mode(0o644)).unwrap();
    assert_eq!(world.sync(), "");
    assert_eq!(world.apps(), ["disktree.app"]);
}
