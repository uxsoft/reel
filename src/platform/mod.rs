//! What differs between Linux and macOS. The engine does the rest.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::{
    doctor::Check,
    fsutil,
    paths::Paths,
    sidecar::{App, Os},
    state::{Entry, Kind},
};

mod stub;
#[cfg(test)]
pub mod testing;

/// Something a platform wants to have at `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub path: PathBuf,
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
    },
}

impl Artifact {
    pub fn new(app: &App, path: PathBuf, content: Content) -> Self {
        Self {
            path,
            content,
            package: app.package.to_string(),
            tool: app.tool.clone(),
            version: app.version.clone(),
        }
    }

    pub fn entry(&self) -> Entry {
        let (kind, hash, bundle_id) = match &self.content {
            Content::File(bytes) => (Kind::File, fsutil::sha256(bytes), None),
            Content::Bundle {
                hash, bundle_id, ..
            } => (Kind::Bundle, hash.clone(), bundle_id.clone()),
        };
        Entry {
            path: self.path.clone(),
            kind,
            hash,
            package: self.package.clone(),
            tool: self.tool.clone(),
            version: self.version.clone(),
            bundle_id,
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

    /// `false` for the stub. `reel desktop sync` then changes nothing.
    fn supported(&self) -> bool {
        true
    }

    /// The folders reel may place files in and remove them from.
    fn managed_roots(&self) -> Vec<PathBuf>;

    /// Everything the app should have on this desktop.
    fn artifacts(&self, app: &App, warnings: &mut Vec<String>) -> Result<Vec<Artifact>>;

    /// Reads the `.app` folder at `path`.
    fn inspect_bundle(&self, path: &Path) -> Result<BundleInfo>;

    /// Copies a bundle to `path`, and replaces the bundle that may already be there.
    fn place_bundle(&self, source: &Path, path: &Path) -> Result<()>;

    fn remove_bundle(&self, path: &Path) -> Result<()>;

    /// Runs after a sync that changed something, for example to refresh caches. Returns warnings.
    fn after_sync(&self) -> Vec<String>;

    /// Additional checks for `reel doctor`.
    fn doctor(&self) -> Vec<Check>;
}

/// The backend for this computer. The Linux and macOS ones plug in here.
pub fn current(_paths: &Paths) -> Box<dyn Platform> {
    Box::new(stub::Stub)
}
