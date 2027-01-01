//! `reel.toml`: parsing, validation, and resolving its paths for one installed version.
//!
//! The rules are those of `schema/reel.schema.json` in reel-registry.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

use crate::{
    command,
    confine::{TreeFile, check_relative, confine, confine_tree, has_parent},
    deb,
    mise::InstalledTool,
    registry::{Package, Registry},
    version::strip_v,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Macos,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sidecar {
    app_id: String,
    linux: Option<Linux>,
    macos: Option<Macos>,
    // Settings for the registry's own CI.
    #[serde(rename = "scan")]
    _scan: Option<toml::Table>,
    #[serde(rename = "watch")]
    _watch: Option<toml::Table>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Linux {
    deb: Option<Deb>,
    desktop: Option<Desktop>,
    #[serde(default)]
    icons: Vec<Icon>,
    icon_tree: Option<String>,
}

/// A `.deb` that mise saved without unpacking it. See [`deb::unpack`].
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Deb {
    /// The name in the install dir under which mise saved the package.
    file: String,
    /// The path of the program in the package.
    program: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Desktop {
    file: Option<String>,
    template: Option<String>,
    substitute: Option<BTreeMap<String, String>>,
    registry_file: Option<String>,
    exec: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Icon {
    src: Option<String>,
    registry_file: Option<String>,
    size: String,
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Macos {
    app: String,
    command: Option<Command>,
}

/// For an app that can't be started through the link mise makes. See [`command::write`].
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    /// The path in the install dir of mise's link.
    file: String,
    /// The path in the install dir of the program.
    program: String,
}

impl Sidecar {
    pub fn parse(text: &str) -> Result<Self> {
        let sidecar: Self = toml::from_str(text)?;
        sidecar.validate()?;
        Ok(sidecar)
    }

    fn validate(&self) -> Result<()> {
        check_name(&self.app_id).context("app_id")?;
        ensure!(
            self.linux.is_some() || self.macos.is_some(),
            "neither [linux] nor [macos] is set"
        );
        if let Some(linux) = &self.linux {
            if let Some(deb) = &linux.deb {
                deb.validate().context("linux.deb")?;
            }
            if let Some(desktop) = &linux.desktop {
                desktop.validate().context("linux.desktop")?;
            }
            for icon in &linux.icons {
                icon.validate().context("linux.icons")?;
            }
            if let Some(tree) = &linux.icon_tree {
                check_install_path(tree).context("linux.icon_tree")?;
            }
        }
        if let Some(macos) = &self.macos {
            check_install_path(&macos.app).context("macos.app")?;
            ensure!(macos.app.ends_with(".app"), "macos.app must end in .app");
            if let Some(command) = &macos.command {
                command.validate(&macos.app).context("macos.command")?;
            }
        }
        Ok(())
    }
}

impl Deb {
    fn validate(&self) -> Result<()> {
        check_name(&self.file)?;
        ensure!(
            !self.file.starts_with('.') && self.file != deb::FOLDER,
            "the file can't be called {:?}",
            self.file
        );
        check_install_path(&self.program)
    }
}

impl Command {
    fn validate(&self, app: &str) -> Result<()> {
        check_install_path(&self.file)?;
        check_install_path(&self.program)?;
        let in_app = |path: &str| Path::new(path).starts_with(app);
        ensure!(in_app(&self.program), "the program must be in {app}");
        // A signed app may not contain other files.
        ensure!(!in_app(&self.file), "the file can't be in {app}");
        Ok(())
    }
}

impl Desktop {
    fn validate(&self) -> Result<()> {
        match (&self.file, &self.template, &self.registry_file) {
            (Some(file), None, None) => check_install_path(file)?,
            (None, Some(template), None) => check_install_path(template)?,
            (None, None, Some(file)) => {
                check_registry_path(file)?;
                ensure!(
                    file.ends_with(".desktop"),
                    "registry_file must end in .desktop"
                );
            }
            _ => bail!("set exactly one of file, template and registry_file"),
        }
        ensure!(
            self.template.is_some() == self.substitute.is_some(),
            "template and substitute go together"
        );
        for (key, value) in self.substitute.iter().flatten() {
            let valid = key.starts_with(|c: char| c.is_ascii_uppercase())
                && key
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
            ensure!(valid, "invalid placeholder {key:?}");
            check_value(value).with_context(|| format!("substitute.{key}"))?;
        }
        if let Some(exec) = &self.exec {
            check_install_path(exec_path(exec)?).context("exec")?;
            ensure!(
                !exec.contains(char::is_whitespace),
                "exec can't contain spaces"
            );
        }
        Ok(())
    }
}

impl Icon {
    fn validate(&self) -> Result<()> {
        check_name(&self.name)?;
        ensure!(
            self.size == "scalable" || is_pixel_size(&self.size),
            "invalid size {:?}",
            self.size
        );
        match (&self.src, &self.registry_file) {
            (Some(src), None) => check_install_path(src),
            (None, Some(file)) => check_registry_path(file),
            _ => bail!("set exactly one of src and registry_file"),
        }
    }
}

/// `NxN`, without leading zeros.
pub(crate) fn is_pixel_size(size: &str) -> bool {
    let number =
        |n: &str| !n.is_empty() && !n.starts_with('0') && n.chars().all(|c| c.is_ascii_digit());
    size.split_once('x')
        .is_some_and(|(w, h)| number(w) && number(h))
}

/// `app_id` and icon names become file names.
fn check_name(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    ensure!(valid, "invalid name {name:?}");
    Ok(())
}

fn check_install_path(path: &str) -> Result<()> {
    check_relative(path)?;
    // Only {version} and {arch}: {install_dir} would make the path absolute.
    expand(path, &[("version", "0"), ("arch", "x")]).map(drop)
}

fn check_registry_path(path: &str) -> Result<()> {
    check_relative(path)?;
    let valid = path.strip_prefix("files/").is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._/-".contains(c))
    });
    ensure!(valid, "registry_file {path:?} must be below files/");
    Ok(())
}

/// A value for a template. It may be a path in the install dir, but no other path and no URL.
fn check_value(value: &str) -> Result<()> {
    ensure!(
        !value.chars().any(char::is_control),
        "control character in {value:?}"
    );
    ensure!(!value.contains("://"), "URL {value:?} isn't allowed");
    ensure!(
        !value.starts_with('/') && !has_parent(value),
        "path {value:?} isn't inside {{install_dir}}"
    );
    expand(
        value,
        &[("version", "0"), ("arch", "x"), ("install_dir", "/")],
    )
    .map(drop)
}

/// The part of `exec` after `{install_dir}/`.
fn exec_path(exec: &str) -> Result<&str> {
    exec.strip_prefix("{install_dir}/")
        .with_context(|| format!("exec {exec:?} must start with {{install_dir}}/"))
}

/// Replaces `{name}`. Unknown variables and stray braces are errors.
fn expand(text: &str, variables: &[(&str, &str)]) -> Result<String> {
    let mut result = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(['{', '}']) {
        result.push_str(&rest[..start]);
        let (name, after) = rest[start..]
            .strip_prefix('{')
            .and_then(|tail| tail.split_once('}'))
            .with_context(|| format!("stray brace in {text:?}"))?;
        let (_, value) = variables
            .iter()
            .find(|(known, _)| *known == name)
            .with_context(|| format!("unknown variable {{{name}}} in {text:?}"))?;
        result.push_str(value);
        rest = after;
    }
    result.push_str(rest);
    Ok(result)
}

/// An installed app with its sidecar, for one platform. Every path exists and is confined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct App {
    pub tool: String,
    pub package: Package,
    /// Without a leading `v`.
    pub version: String,
    /// As mise reports it.
    pub install_dir: PathBuf,
    pub app_id: String,
    /// Set only on Linux.
    pub linux: LinuxFiles,
    /// The `.app` bundle. Set only on macOS.
    pub bundle: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinuxFiles {
    pub desktop: Option<DesktopEntry>,
    pub icons: Vec<IconFile>,
    pub icon_tree: Vec<TreeFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    pub source: PathBuf,
    /// Values for the `@KEY@` placeholders. `None` if the file isn't a template.
    pub substitute: Option<BTreeMap<String, String>>,
    /// Replaces the program in `Exec` and `TryExec`. Not canonicalized, so it starts with the
    /// install path that mise reports.
    pub exec: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconFile {
    pub source: PathBuf,
    /// The path in reel.toml. `source` can have another extension, if this is a symlink.
    pub named: PathBuf,
    /// `scalable` or `NxN`
    pub size: String,
    /// Without an extension.
    pub name: String,
}

struct Resolver<'a> {
    tool: &'a InstalledTool,
    package: &'a Package,
    registry: &'a Registry,
    install_dir: &'a str,
    version: &'a str,
    arch: &'a str,
}

impl Resolver<'_> {
    fn expand(&self, path: &str) -> Result<String> {
        expand(path, &[("version", self.version), ("arch", self.arch)])
    }

    fn install_path(&self, path: &str) -> Result<PathBuf> {
        confine(&self.tool.install_path, &self.expand(path)?)
    }

    fn registry_path(&self, path: &str) -> Result<PathBuf> {
        let folder = self.registry.package_folder_with(self.package, path)?;
        confine(&folder, path)
    }

    fn either(&self, install: Option<&String>, registry: Option<&String>) -> Result<PathBuf> {
        match (install, registry) {
            (Some(path), _) => self.install_path(path),
            (_, Some(path)) => self.registry_path(path),
            _ => bail!("no source file"),
        }
    }

    fn desktop(&self, desktop: &Desktop) -> Result<DesktopEntry> {
        let install = desktop.file.as_ref().or(desktop.template.as_ref());
        let variables = [
            ("version", self.version),
            ("arch", self.arch),
            ("install_dir", self.install_dir),
        ];
        let substitute = desktop.substitute.as_ref().map(|values| {
            values
                .iter()
                .map(|(key, value)| Ok((key.clone(), expand(value, &variables)?)))
                .collect::<Result<_>>()
        });
        let exec = desktop.exec.as_ref().map(|exec| {
            let path = self.expand(exec_path(exec)?)?;
            confine(&self.tool.install_path, &path).context("exec")?;
            anyhow::Ok(self.tool.install_path.join(path))
        });
        Ok(DesktopEntry {
            source: self.either(install, desktop.registry_file.as_ref())?,
            substitute: substitute.transpose()?,
            exec: exec.transpose()?,
        })
    }

    fn linux(&self, linux: &Linux) -> Result<LinuxFiles> {
        let icon = |icon: &Icon| {
            Ok(IconFile {
                source: self.either(icon.src.as_ref(), icon.registry_file.as_ref())?,
                named: icon
                    .src
                    .as_ref()
                    .or(icon.registry_file.as_ref())
                    .context("no source file")?
                    .into(),
                size: icon.size.clone(),
                name: icon.name.clone(),
            })
        };
        Ok(LinuxFiles {
            desktop: linux
                .desktop
                .as_ref()
                .map(|d| self.desktop(d))
                .transpose()?,
            icons: linux.icons.iter().map(icon).collect::<Result<_>>()?,
            icon_tree: match &linux.icon_tree {
                Some(tree) => confine_tree(&self.tool.install_path, &self.expand(tree)?)?,
                None => Vec::new(),
            },
        })
    }
}

impl Sidecar {
    /// Does in the install dir what mise couldn't: unpacks a `.deb`, and makes the command of a
    /// macOS app work. This has to come before [`Self::resolve`].
    pub fn prepare(&self, tool: &InstalledTool, os: Os, arch: &str) -> Result<()> {
        let variables = [("version", strip_v(&tool.version)), ("arch", arch)];
        let dir = &tool.install_path;
        let package = self.linux.as_ref().and_then(|linux| linux.deb.as_ref());
        let command = self.macos.as_ref().and_then(|macos| macos.command.as_ref());
        match (os, package, command) {
            (Os::Linux, Some(package), _) => {
                deb::unpack(dir, &package.file, &expand(&package.program, &variables)?)
            }
            (Os::Macos, _, Some(command)) => command::write(
                dir,
                &expand(&command.file, &variables)?,
                &expand(&command.program, &variables)?,
            )
            .context("macos.command"),
            _ => Ok(()),
        }
    }

    /// Finds the files of the installed version. Only the section for `os` is looked at, because
    /// the files of the other one aren't installed.
    pub fn resolve(
        &self,
        tool: &InstalledTool,
        package: &Package,
        registry: &Registry,
        os: Os,
        arch: &str,
    ) -> Result<App> {
        let version = strip_v(&tool.version);
        let resolver = Resolver {
            tool,
            package,
            registry,
            install_dir: tool
                .install_path
                .to_str()
                .context("the install path isn't valid UTF-8")?,
            version,
            arch,
        };
        let linux = match (&self.linux, os) {
            (Some(linux), Os::Linux) => resolver.linux(linux)?,
            _ => LinuxFiles::default(),
        };
        let bundle = match (&self.macos, os) {
            (Some(macos), Os::Macos) => Some(resolver.install_path(&macos.app)?),
            _ => None,
        };
        Ok(App {
            tool: tool.name.clone(),
            package: package.clone(),
            version: version.to_owned(),
            install_dir: tool.install_path.clone(),
            app_id: self.app_id.clone(),
            linux,
            bundle,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };

    use super::*;
    use crate::{desktop_file, registry::Source};

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    fn registry() -> Registry {
        Registry::new(Source::Local(fixtures().join("registry")), Path::new("/x"))
    }

    /// An install dir with the given files. The path is canonical.
    fn install(files: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap().join("installs/app/1");
        fs::create_dir_all(&dir).unwrap();
        for file in files {
            touch(&dir.join(file));
        }
        (temp, dir)
    }

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }

    fn resolve_text(text: &str, package: &str, version: &str, dir: &Path, os: Os) -> Result<App> {
        let tool = InstalledTool {
            name: "aqua:app".into(),
            version: version.into(),
            install_path: dir.into(),
        };
        let arch = if os == Os::Linux { "x86_64" } else { "aarch64" };
        let package = Package::parse(package)?;
        Sidecar::parse(text)?.resolve(&tool, &package, &registry(), os, arch)
    }

    fn resolve_seed(package: &str, version: &str, dir: &Path, os: Os) -> App {
        let text = registry()
            .sidecar(&Package::parse(package).unwrap())
            .unwrap()
            .unwrap();
        resolve_text(&text, package, version, dir, os).unwrap()
    }

    #[test]
    fn disktree_template() {
        let base = "disktree-0.11.0-x86_64-linux";
        let (_temp, dir) = install(&[
            &format!("{base}/disktree.desktop.in"),
            &format!("{base}/disktree.svg"),
        ]);
        let app = resolve_seed("tobi/disktree", "v0.11.0", &dir, Os::Linux);
        assert_eq!(
            (app.app_id.as_str(), app.version.as_str()),
            ("disktree", "0.11.0")
        );
        let desktop = app.linux.desktop.unwrap();
        assert_eq!(desktop.source, dir.join(base).join("disktree.desktop.in"));
        assert_eq!(
            desktop.substitute.unwrap(),
            BTreeMap::from([
                ("BINDIR".into(), format!("{}/{base}", dir.display())),
                ("VERSION".into(), "0.11.0".into()),
            ])
        );
        assert_eq!(app.linux.icons[0].size, "scalable");
        assert_eq!(app.bundle, None);
    }

    #[test]
    fn girard_tree() {
        let base = "girard-0.1.66-linux-x86_64";
        let (_temp, dir) = install(&[
            &format!("{base}/bin/girard"),
            &format!("{base}/share/applications/dev.uxsoft.Girard.desktop"),
            &format!("{base}/share/icons/hicolor/48x48/apps/dev.uxsoft.Girard.png"),
        ]);
        let app = resolve_seed("uxsoft/girard-rs", "0.1.66", &dir, Os::Linux);
        assert_eq!(
            app.linux.desktop.unwrap().exec.unwrap(),
            dir.join(base).join("bin/girard")
        );
        assert_eq!(
            app.linux.icon_tree[0].relative,
            Path::new("48x48/apps/dev.uxsoft.Girard.png")
        );
    }

    #[test]
    fn steam_in_rust_registry_files_and_bundle() {
        let package = "madonchik123/SteamInRust";
        let (_temp, dir) = install(&["steam-in-rust", "SteamInRust.app/Contents/Info.plist"]);
        let app = resolve_seed(package, "0.24.1", &dir, Os::Linux);
        let files = fixtures().join("registry/pkgs").join(package).join("files");
        assert_eq!(
            app.linux.desktop.unwrap().source,
            files.join("steam-in-rust.desktop")
        );
        assert_eq!(app.linux.icons[0].source, files.join("steam-in-rust.png"));

        let app = resolve_seed(package, "0.24.1", &dir, Os::Macos);
        assert_eq!(app.bundle, Some(dir.join("SteamInRust.app")));
        assert_eq!(app.linux, LinuxFiles::default());
    }

    /// mise saves the AppImage under the command's name, and the version has four numbers.
    #[test]
    fn bambu_studio_appimage() {
        let (_temp, dir) = install(&["bambu-studio"]);
        let program = dir.join("bambu-studio");
        let app = resolve_seed("bambulab.com/bambu-studio", "02.09.02.65", &dir, Os::Linux);
        assert_eq!(app.linux.icons.len(), 3);
        let desktop = app.linux.desktop.as_ref().unwrap();
        let text = fs::read_to_string(&desktop.source).unwrap();
        assert!(text.contains("\nExec=bambu-studio %U\n"));

        let set_mode = |mode| fs::set_permissions(&program, fs::Permissions::from_mode(mode));
        set_mode(0o644).unwrap();
        let error = desktop_file::render(&app, desktop, &text).unwrap_err();
        assert!(
            format!("{error:#}").contains("isn't a program"),
            "{error:#}"
        );

        set_mode(0o755).unwrap();
        let launcher = desktop_file::render(&app, desktop, &text).unwrap();
        for line in [
            &format!("Exec={} %U", program.display()),
            "StartupWMClass=bambu-studio",
            "X-Reel-Version=02.09.02.65",
        ] {
            assert!(
                launcher.lines().any(|l| l == line),
                "{line} isn't in\n{launcher}"
            );
        }
    }

    /// The launcher has a second action, and TryExec names the program too.
    #[test]
    fn ghostty_appimage() {
        let (_temp, dir) = install(&["ghostty", "Ghostty.app/Contents/Info.plist"]);
        let program = dir.join("ghostty");
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let app = resolve_seed("ghostty.org/ghostty", "1.4.0", &dir, Os::Linux);
        assert_eq!(app.app_id, "com.mitchellh.ghostty");
        assert_eq!(app.linux.icons.len(), 5);
        let desktop = app.linux.desktop.as_ref().unwrap();
        let text = fs::read_to_string(&desktop.source).unwrap();
        let launcher = desktop_file::render(&app, desktop, &text).unwrap();
        let exec = format!("Exec={} --gtk-single-instance=true", program.display());
        assert_eq!(launcher.lines().filter(|l| *l == exec).count(), 2);
        let try_exec = format!("TryExec={}", program.display());
        assert!(launcher.lines().any(|l| l == try_exec), "{launcher}");

        let app = resolve_seed("ghostty.org/ghostty", "1.4.0", &dir, Os::Macos);
        assert_eq!(app.bundle, Some(dir.join("Ghostty.app")));
    }

    #[test]
    fn invalid_samples_of_the_registry() {
        let mut count = 0;
        for entry in fs::read_dir(fixtures().join("invalid")).unwrap() {
            let path = entry.unwrap().path();
            let text = fs::read_to_string(&path).unwrap();
            assert!(Sidecar::parse(&text).is_err(), "{path:?} was accepted");
            count += 1;
        }
        assert_eq!(count, 11);
    }

    #[test]
    fn more_invalid_sidecars() {
        for body in [
            "",
            "[linux.desktop]\nexec = '{install_dir}/x'",
            "[linux.deb]\nfile = 'x'",
            "[linux.deb]\nfile = 'a/x'\nprogram = 'usr/bin/x'",
            "[linux.deb]\nfile = 'deb'\nprogram = 'usr/bin/x'",
            "[linux.deb]\nfile = '..'\nprogram = 'usr/bin/x'",
            "[linux.deb]\nfile = 'x'\nprogram = '/usr/bin/x'",
            "[linux.deb]\nfile = 'x'\nprogram = 'usr/../../x'",
            "[linux.desktop]\ntemplate = 'a.in'",
            "[linux.desktop]\nfile = 'a'\nexec = '{install_dir}/../x'",
            "[linux.desktop]\nfile = 'a'\nexec = '{install_dir}/a b'",
            "[linux.desktop]\nfile = '{install_dir}/a'",
            "[linux.desktop]\nfile = 'a{version'",
            "[linux.desktop]\nregistry_file = 'files/a.sh'",
            "[linux.desktop]\nregistry_file = 'reel.desktop'",
            "[linux.desktop]\ntemplate = 'a'\nsubstitute = { A = '{install_dir}/../x' }",
            "[linux.desktop]\ntemplate = 'a'\nsubstitute = { A = '/usr/bin' }",
            "[linux.desktop]\ntemplate = 'a'\nsubstitute = { A = \"x\\nExec=evil\" }",
            "[linux.desktop]\ntemplate = 'a'\nsubstitute = { a = 'x' }",
            "[[linux.icons]]\nsize = '1x1'\nname = 'x'",
            "[[linux.icons]]\nsrc = 'a'\nsize = '0x1'\nname = 'x'",
            "[[linux.icons]]\nsrc = 'a'\nsize = '1x1'\nname = '../x'",
            "[macos]\napp = 'x'",
            "[macos]\napp = 'X.app'\ncommand = { file = 'x' }",
            "[macos]\napp = 'X.app'\ncommand = { file = '../x', program = 'X.app/x' }",
            "[macos]\napp = 'X.app'\ncommand = { file = 'X.app/x', program = 'X.app/x' }",
            "[macos]\napp = 'X.app'\ncommand = { file = 'x', program = 'Y.app/x' }",
            "[windows]\napp = 'x'",
        ] {
            let text = format!("app_id = 'x'\n{body}");
            assert!(Sidecar::parse(&text).is_err(), "accepted: {body}");
        }
    }

    #[test]
    fn ci_sections_are_ignored() {
        let text = "app_id = 'x'\n[macos]\napp = 'X.app'\n[scan]\nnew = 1\n[watch]\nnew = true";
        Sidecar::parse(text).unwrap();
    }

    #[test]
    fn resolved_paths_are_confined() {
        let (_temp, dir) = install(&["real"]);
        touch(&dir.join("../../secret"));
        symlink("../../secret", dir.join("out")).unwrap();
        let resolve = |body: &str, version: &str| {
            let text = format!("app_id = 'x'\n[linux.desktop]\n{body}");
            resolve_text(&text, "tobi/disktree", version, &dir, Os::Linux)
        };
        resolve("file = 'real'\nexec = '{install_dir}/real'", "1").unwrap();
        assert!(resolve("file = 'out'", "1").is_err());
        assert!(resolve("file = 'real'\nexec = '{install_dir}/out'", "1").is_err());
        assert!(resolve("file = 'real'\nexec = '{install_dir}/missing'", "1").is_err());
        // A version can't smuggle in a parent folder either.
        assert!(resolve("file = '{version}/secret'", "../..").is_err());
        // Files of another package can't be named, and missing ones are an error.
        assert!(resolve("registry_file = 'files/steam-in-rust.desktop'", "1").is_err());
    }
}
