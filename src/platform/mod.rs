//! What differs between Linux and macOS. The engine does the rest.

use std::{
    ffi::OsStr,
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::SystemTime,
};

use anyhow::{Context, Result, bail};

use crate::{
    doctor::Check,
    fsutil,
    paths::Paths,
    sidecar::{App, Os},
    state::{Entry, Kind},
};

mod linux;
mod macos;
#[cfg(test)]
pub mod testing;

/// Something a platform wants to have at `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub path: PathBuf,
    /// The one of [`Platform::managed_roots`] that `path` is in.
    pub root: PathBuf,
    pub content: Content,
    /// `owner/repo`
    pub package: String,
    pub tool: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    File(Vec<u8>),
    Bundle {
        source: PathBuf,
        /// Computed like [`BundleInfo::hash`].
        hash: String,
        bundle_id: Option<String>,
        /// The source's own [`BundleInfo::version`]. Upstreams don't always keep it in step with
        /// their release tags.
        version: Option<String>,
    },
}

impl Artifact {
    pub fn new(app: &App, root: &Path, name: impl AsRef<Path>, content: Content) -> Self {
        Self {
            path: root.join(name),
            root: root.to_owned(),
            content,
            package: app.package.to_string(),
            tool: app.tool.clone(),
            version: app.version.clone(),
        }
    }

    pub fn entry(&self) -> Entry {
        let (kind, hash, bundle_id, bundle_version) = match &self.content {
            Content::File(bytes) => (Kind::File, fsutil::sha256(bytes), None, None),
            Content::Bundle {
                hash,
                bundle_id,
                version,
                ..
            } => (
                Kind::Bundle,
                hash.clone(),
                bundle_id.clone(),
                version.clone(),
            ),
        };
        Entry {
            path: self.path.clone(),
            root: Some(self.root.clone()),
            kind,
            hash,
            package: self.package.clone(),
            tool: self.tool.clone(),
            version: self.version.clone(),
            bundle_id,
            bundle_version,
            pending: None,
        }
    }
}

/// An `.app` on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleInfo {
    pub hash: String,
    /// `CFBundleIdentifier`
    pub bundle_id: Option<String>,
    /// `CFBundleShortVersionString`
    pub version: Option<String>,
}

pub trait Platform {
    fn os(&self) -> Os;

    /// The folders reel may place files in. They are filled in this order. Files can be removed
    /// from the folder they were placed in, too, even if it isn't one of these any more.
    fn managed_roots(&self) -> Vec<PathBuf>;

    /// Everything the app should have on this desktop.
    fn artifacts(&self, app: &App, warnings: &mut Vec<String>) -> Result<Vec<Artifact>>;

    /// Reads the `.app` folder at `path`.
    fn inspect_bundle(&self, path: &Path) -> Result<BundleInfo>;

    /// Copies a bundle to `path`. With `replace: false`, a path that exists by then is an error.
    ///
    /// All or nothing: a failure must leave `path` as it was, and never half a bundle, because
    /// reel wouldn't recognise that as its own. [`replace_folder`] takes care of this.
    fn place_bundle(&self, source: &Path, path: &Path, replace: bool) -> Result<()>;

    fn remove_bundle(&self, path: &Path) -> Result<()>;

    /// Runs after a sync that changed something, for example to refresh caches. `placed` holds
    /// the new and the replaced files and bundles. Returns warnings.
    fn after_sync(&self, placed: &[PathBuf]) -> Vec<String>;

    /// Additional checks for `reel doctor`.
    fn doctor(&self) -> Vec<Check>;
}

/// Fills a temporary folder next to `path` with `copy`, then renames it to `path`. If anything
/// fails, the temporary folder is removed and `path` stays as it was.
pub fn replace_folder(
    path: &Path,
    replace: bool,
    copy: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let parent = path.parent().context("path has no parent folder")?;
    fs::create_dir_all(parent)?;
    let temp = tempfile::Builder::new()
        .prefix(".reel-")
        .tempdir_in(parent)?;
    let (new, old) = (temp.path().join("new"), temp.path().join("old"));
    copy(&new)?;
    let exists = path.symlink_metadata().is_ok();
    anyhow::ensure!(replace || !exists, "{} already exists", path.display());
    if exists {
        fs::rename(path, &old)?;
    }
    if let Err(error) = fs::rename(&new, path) {
        if exists && fs::rename(&old, path).is_err() {
            // Deleting the temporary folder would delete the only copy.
            let kept = temp.keep().join("old");
            return Err(error).context(format!("the previous app is now in {}", kept.display()));
        }
        return Err(error.into());
    }
    Ok(())
}

fn touch(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|dir| dir.set_modified(SystemTime::now()))
        .with_context(|| format!("cannot update the time of {}", dir.display()))
}

/// `false` if the tool isn't installed. An error if it fails.
fn run_tool(tool: &str, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<bool> {
    let output = match Command::new(tool).args(args).stdin(Stdio::null()).output() {
        Ok(output) => output,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).context(format!("cannot run {tool}")),
    };
    if !output.status.success() {
        let text = [output.stdout, output.stderr].concat();
        let text = String::from_utf8_lossy(&text);
        bail!("{tool} failed ({}): {}", output.status, text.trim());
    }
    Ok(true)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
compile_error!("reel supports only Linux and macOS");

/// The backend for this computer.
pub fn current(paths: &Paths) -> Box<dyn Platform> {
    // Not `#[cfg]`, so that both always compile.
    if cfg!(target_os = "linux") {
        Box::new(linux::Linux::new(paths.data_home.clone()))
    } else {
        Box::new(macos::Macos::new(&paths.home))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_copy_leaves_no_trace() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("X.app");
        let fill = |text: &'static str| {
            move |dir: &Path| {
                fs::create_dir(dir)?;
                Ok(fs::write(dir.join("file"), text)?)
            }
        };
        let half = |dir: &Path| {
            fill("half")(dir)?;
            anyhow::bail!("disk full")
        };
        let names = || {
            fs::read_dir(temp.path())
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect::<Vec<_>>()
        };
        let text = || fs::read_to_string(path.join("file")).unwrap();

        assert!(replace_folder(&path, false, half).is_err());
        assert!(names().is_empty());

        replace_folder(&path, false, fill("one")).unwrap();
        assert!(replace_folder(&path, true, half).is_err());
        assert!(replace_folder(&path, false, fill("two")).is_err());
        assert_eq!((names().len(), text().as_str()), (1, "one"));

        replace_folder(&path, true, fill("two")).unwrap();
        assert_eq!((names().len(), text().as_str()), (1, "two"));
    }
}
