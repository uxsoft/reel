//! Launchers and icons below `~/.local/share`.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::SystemTime,
};

use anyhow::{Context, Result, bail, ensure};

use super::{Artifact, BundleInfo, Content, Platform};
use crate::{
    confine::TreeFile,
    desktop_file,
    doctor::Check,
    sidecar::{App, DesktopEntry, Os, is_pixel_size},
};

const VALIDATE: &str = "desktop-file-validate";
const UPDATE_DATABASE: &str = "update-desktop-database";
const UPDATE_ICON_CACHE: &str = "gtk-update-icon-cache";
const ICON_EXTENSIONS: [&str; 3] = ["png", "svg", "xpm"];

pub struct Linux {
    applications: PathBuf,
    hicolor: PathBuf,
    /// COSMIC is running and there was no icon folder yet, so its programs don't know about it.
    cosmic_misses_icons: bool,
}

impl Linux {
    pub fn new(data_home: PathBuf) -> Self {
        let hicolor = data_home.join("icons/hicolor");
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        Self {
            applications: data_home.join("applications"),
            cosmic_misses_icons: is_cosmic(&desktop) && !hicolor.is_dir(),
            hicolor,
        }
    }

    fn has_icon_cache(&self) -> bool {
        self.hicolor.join("icon-theme.cache").is_file()
    }

    /// The icons, by their path in the hicolor theme.
    fn icons(app: &App) -> Result<BTreeMap<String, &Path>> {
        let mut icons = BTreeMap::new();
        for file in &app.linux.icon_tree {
            if let Some(path) = tree_icon(file)? {
                icons.insert(path, file.source.as_path());
            }
        }
        ensure!(
            app.linux.icon_tree.is_empty() == icons.is_empty(),
            "the icon tree has no icons in <size>/apps"
        );
        // Icons that the sidecar names one by one win over the tree. The format doesn't matter,
        // because a desktop would prefer the tree's png to a listed svg.
        for icon in &app.linux.icons {
            for extension in ICON_EXTENSIONS {
                icons.remove(&format!("{}/apps/{}.{extension}", icon.size, icon.name));
            }
        }
        for icon in &app.linux.icons {
            let extension = icon_extension(&icon.named)
                .or_else(|| icon_extension(&icon.source))
                .with_context(|| {
                    format!("{} isn't a png, svg or xpm file", icon.named.display())
                })?;
            let path = format!("{}/apps/{}.{extension}", icon.size, icon.name);
            icons.insert(path, &icon.source);
        }
        Ok(icons)
    }
}

impl Platform for Linux {
    fn os(&self) -> Os {
        Os::Linux
    }

    fn managed_roots(&self) -> Vec<PathBuf> {
        // Icons first: a desktop looks up the icon as soon as it sees the launcher, and COSMIC
        // remembers for a while that there was none.
        vec![self.hicolor.clone(), self.applications.clone()]
    }

    fn artifacts(&self, app: &App, warnings: &mut Vec<String>) -> Result<Vec<Artifact>> {
        let mut artifacts = Vec::new();
        if let Some(desktop) = &app.linux.desktop {
            let name = format!("{}.desktop", app.app_id);
            let text = launcher(app, desktop)
                .with_context(|| format!("cannot use {}", desktop.source.display()))?;
            if let Err(error) = validate(&name, &text) {
                warnings.push(format!("{}: {error:#}", app.package));
            }
            artifacts.push(Artifact::new(
                app,
                &self.applications,
                name,
                Content::File(text.into_bytes()),
            ));
        }
        for (path, source) in Self::icons(app)? {
            let bytes =
                fs::read(source).with_context(|| format!("cannot read {}", source.display()))?;
            artifacts.push(Artifact::new(
                app,
                &self.hicolor,
                path,
                Content::File(bytes),
            ));
        }
        Ok(artifacts)
    }

    fn inspect_bundle(&self, _: &Path) -> Result<BundleInfo> {
        bail!("Linux has no app bundles")
    }

    fn place_bundle(&self, _: &Path, _: &Path, _: bool) -> Result<()> {
        bail!("Linux has no app bundles")
    }

    fn remove_bundle(&self, _: &Path) -> Result<()> {
        bail!("Linux has no app bundles")
    }

    fn after_sync(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        let mut check = |result: Result<()>| {
            warnings.extend(result.err().map(|error| format!("{error:#}")));
        };
        if self.applications.is_dir() {
            check(run(UPDATE_DATABASE, [&self.applications]));
        }
        if self.hicolor.is_dir() {
            // Desktops look at this time to notice new icons, and to tell if the cache is outdated.
            check(touch(&self.hicolor));
            // A new cache would hide icons that other programs add later without updating it.
            if self.has_icon_cache() {
                let hicolor = self.hicolor.as_os_str();
                check(run(
                    UPDATE_ICON_CACHE,
                    [OsStr::new("-f"), OsStr::new("-t"), hicolor],
                ));
            }
            if self.cosmic_misses_icons {
                warnings.push(
                    "COSMIC looks for icon folders only when it starts. Log out and in again once to see the icons of the new apps"
                        .into(),
                );
            }
        }
        warnings
    }

    fn doctor(&self) -> Vec<Check> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        [
            (UPDATE_DATABASE, "desktop-file-utils"),
            (VALIDATE, "desktop-file-utils"),
            (UPDATE_ICON_CACHE, "gtk-update-icon-cache"),
        ]
        .into_iter()
        .filter(|(tool, _)| *tool != UPDATE_ICON_CACHE || self.has_icon_cache())
        .map(|(tool, package)| {
            if std::env::split_paths(&path).any(|dir| dir.join(tool).is_file()) {
                Check::ok(format!("{tool} is installed"))
            } else {
                Check::warning(format!("{tool} is missing. Install the package {package}"))
            }
        })
        .collect()
    }
}

/// `XDG_CURRENT_DESKTOP` is a list, for example `pop:COSMIC`.
fn is_cosmic(desktop: &str) -> bool {
    desktop
        .split(':')
        .any(|name| name.eq_ignore_ascii_case("cosmic"))
}

fn launcher(app: &App, desktop: &DesktopEntry) -> Result<String> {
    let text = fs::read_to_string(&desktop.source)?;
    desktop_file::render(app, desktop, &text)
}

/// The path of an icon in the hicolor theme, or `None` if the file isn't an app icon. An FHS tree
/// can also hold an `index.theme`, a cache or icons for file types.
fn tree_icon(file: &TreeFile) -> Result<Option<String>> {
    let parts: Vec<_> = file.relative.iter().collect();
    let [size, context, _] = parts[..] else {
        return Ok(None);
    };
    let is_app_icon = context == "apps"
        && size.to_str().is_some_and(is_size)
        && icon_extension(&file.relative).is_some();
    if !is_app_icon {
        return Ok(None);
    }
    // owned.json can't store any other name.
    let path = file
        .relative
        .to_str()
        .with_context(|| format!("the name of {} isn't valid UTF-8", file.relative.display()))?;
    Ok(Some(path.to_owned()))
}

/// `scalable`, `symbolic`, `NxN` or `NxN@S`
fn is_size(name: &str) -> bool {
    let (size, scale) = name.split_once('@').unwrap_or((name, "1"));
    matches!(name, "scalable" | "symbolic")
        || is_pixel_size(size) && !scale.is_empty() && scale.chars().all(|c| c.is_ascii_digit())
}

/// `None` if an icon theme can't have files of this format.
fn icon_extension(path: &Path) -> Option<&str> {
    let extension = path.extension()?.to_str()?;
    ICON_EXTENSIONS.contains(&extension).then_some(extension)
}

/// Only checks if `desktop-file-validate` is installed.
fn validate(name: &str, text: &str) -> Result<()> {
    let dir = tempfile::tempdir().context("cannot create a temporary folder")?;
    let file = dir.path().join(name);
    fs::write(&file, text).with_context(|| format!("cannot write {}", file.display()))?;
    run(VALIDATE, [&file])
}

fn touch(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|dir| dir.set_modified(SystemTime::now()))
        .with_context(|| format!("cannot update the time of {}", dir.display()))
}

/// Runs a tool of the desktop. It's fine if it isn't installed.
fn run(tool: &str, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<()> {
    let output = match Command::new(tool).args(args).stdin(Stdio::null()).output() {
        Ok(output) => output,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).context(format!("cannot run {tool}")),
    };
    if !output.status.success() {
        let text = [output.stdout, output.stderr].concat();
        let text = String::from_utf8_lossy(&text);
        bail!("{tool} failed ({}): {}", output.status, text.trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        registry::Package,
        sidecar::{IconFile, LinuxFiles},
    };

    fn app(tree: &[&str], icons: &[(&str, &str, &str)]) -> App {
        App {
            tool: "aqua:x".into(),
            package: Package::parse("o/x").unwrap(),
            version: "1".into(),
            install_dir: "/i".into(),
            app_id: "x".into(),
            linux: LinuxFiles {
                desktop: None,
                icons: icons
                    .iter()
                    .map(|(source, size, name)| IconFile {
                        source: source.into(),
                        named: source.into(),
                        size: (*size).into(),
                        name: (*name).into(),
                    })
                    .collect(),
                icon_tree: tree
                    .iter()
                    .map(|path| TreeFile {
                        source: Path::new("/tree").join(path),
                        relative: path.into(),
                    })
                    .collect(),
            },
            bundle: None,
        }
    }

    #[test]
    fn only_app_icons_are_taken_from_a_tree() {
        let app = app(
            &[
                "index.theme",
                "icon-theme.cache",
                "48x48/apps/x.png",
                "48x48/apps/x.txt",
                "48x48/apps/deep/x.png",
                "48x48/mimetypes/x.png",
                "48x48@2/apps/x.png",
                "48x48@/apps/x.png",
                "big/apps/x.png",
                "scalable/apps/x.svg",
                "symbolic/apps/x-symbolic.svg",
            ],
            &[],
        );
        let icons = Linux::icons(&app).unwrap();
        assert_eq!(
            icons.into_keys().collect::<Vec<_>>(),
            [
                "48x48/apps/x.png",
                "48x48@2/apps/x.png",
                "scalable/apps/x.svg",
                "symbolic/apps/x-symbolic.svg",
            ]
        );
    }

    #[test]
    fn cosmic_is_recognised() {
        assert!(is_cosmic("COSMIC") && is_cosmic("pop:cosmic"));
        assert!(!is_cosmic("") && !is_cosmic("ubuntu:GNOME") && !is_cosmic("cosmic-like"));
    }

    #[test]
    fn listed_icons() {
        let listed = app(&["48x48/apps/x.png"], &[("/own.png", "48x48", "x")]);
        assert_eq!(
            Linux::icons(&listed).unwrap(),
            BTreeMap::from([("48x48/apps/x.png".to_owned(), Path::new("/own.png"))])
        );
        // Another format of the same icon goes too, but only from the tree.
        let formats = app(
            &["48x48/apps/x.png", "48x48/apps/y.png", "16x16/apps/x.png"],
            &[("/x.svg", "48x48", "x"), ("/x.xpm", "48x48", "x")],
        );
        assert_eq!(
            Linux::icons(&formats)
                .unwrap()
                .into_keys()
                .collect::<Vec<_>>(),
            [
                "16x16/apps/x.png",
                "48x48/apps/x.svg",
                "48x48/apps/x.xpm",
                "48x48/apps/y.png"
            ]
        );
        // The name in reel.toml counts, or else that of the file it links to.
        for (named, source) in [("x.png", "/data/icon-256"), ("icon", "/data/x.png")] {
            let mut linked = app(&[], &[(source, "48x48", "x")]);
            linked.linux.icons[0].named = named.into();
            assert!(
                Linux::icons(&linked)
                    .unwrap()
                    .contains_key("48x48/apps/x.png")
            );
        }
        assert!(Linux::icons(&app(&[], &[])).unwrap().is_empty());
        assert!(Linux::icons(&app(&["index.theme"], &[])).is_err());
        for source in ["/x.ico", "/x"] {
            assert!(Linux::icons(&app(&[], &[(source, "48x48", "x")])).is_err());
        }
    }
}
