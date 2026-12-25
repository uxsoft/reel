//! `owned.json`: which files reel placed.

use std::{
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::fsutil;

const SCHEMA: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    File,
    /// A macOS `.app`.
    Bundle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub path: PathBuf,
    /// The managed folder `path` was placed in. It can differ from today's, for example after a
    /// change of `XDG_DATA_HOME`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<PathBuf>,
    pub kind: Kind,
    /// The sha256 of a file, or the platform's hash of a bundle.
    pub hash: String,
    /// `owner/repo`
    pub package: String,
    /// The mise tool name, for example `aqua:disktree`.
    pub tool: String,
    pub version: String,
    /// `CFBundleIdentifier`, for bundles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    /// `CFBundleShortVersionString` of mise's copy, which can differ from `version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_version: Option<String>,
    /// What reel was about to write here. Still set if a sync was interrupted, and then either
    /// this or the rest of the entry describes the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<Pending>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
}

impl Entry {
    /// Whether reel wrote the content with this hash.
    pub fn wrote(&self, hash: &str) -> bool {
        self.hash == hash || self.pending.as_ref().is_some_and(|p| p.hash == hash)
    }

    /// Whether a bundle with this ID is the app reel placed. A bundle without an ID never is.
    pub fn is_app(&self, bundle_id: Option<&str>) -> bool {
        bundle_id.is_some()
            && (self.bundle_id.as_deref() == bundle_id
                || self
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.bundle_id.as_deref() == bundle_id))
    }
}

#[derive(Serialize, Deserialize)]
struct Document {
    schema: u32,
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
struct SchemaOnly {
    schema: u32,
}

pub struct Store {
    dir: PathBuf,
}

/// Released when dropped, or when the process ends.
pub struct Lock {
    _file: File,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("owned.json")
    }

    /// Waits until no other sync is running.
    pub fn lock(&self) -> Result<Lock> {
        let path = self.dir.join("lock");
        let lock = || {
            fs::create_dir_all(&self.dir)?;
            let file = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)?;
            fs4::FileExt::lock(&file)?;
            std::io::Result::Ok(Lock { _file: file })
        };
        lock().with_context(|| format!("cannot lock {}", path.display()))
    }

    /// A missing file means that reel owns nothing. An unreadable one is an error, because
    /// reel would otherwise lose track of its files.
    pub fn load(&self) -> Result<Vec<Entry>> {
        let path = self.file();
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error).context(format!("cannot read {}", path.display())),
        };
        parse(&bytes).with_context(|| format!("cannot read {}", path.display()))
    }

    pub fn save(&self, entries: &[Entry]) -> Result<()> {
        let mut entries = entries.to_vec();
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let mut json = serde_json::to_vec_pretty(&Document {
            schema: SCHEMA,
            entries,
        })?;
        json.push(b'\n');
        fsutil::write_atomic(&self.file(), &json, 0o644, true)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

fn parse(bytes: &[u8]) -> Result<Vec<Entry>> {
    let SchemaOnly { schema } = serde_json::from_slice(bytes)?;
    ensure!(
        schema == SCHEMA,
        "it has schema {schema}, and this reel knows only {SCHEMA}. Update reel"
    );
    Ok(serde_json::from_slice::<Document>(bytes)?.entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_errors() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().join("reel"));
        assert!(store.load().unwrap().is_empty());

        let entry = |path: &str, bundle_id: Option<&str>| Entry {
            path: path.into(),
            root: bundle_id.map(|_| "/".into()),
            kind: Kind::File,
            hash: "00".into(),
            package: "o/r".into(),
            tool: "aqua:r".into(),
            version: "1".into(),
            bundle_id: bundle_id.map(Into::into),
            bundle_version: None,
            pending: bundle_id.map(|id| Pending {
                hash: "01".into(),
                bundle_id: Some(id.into()),
            }),
        };
        let (a, b) = (entry("/a", None), entry("/b", Some("id")));
        store.save(&[b.clone(), a.clone()]).unwrap();
        assert_eq!(store.load().unwrap(), [a, b]);

        for bad in [
            "",
            "{",
            "{\"schema\": 1}",
            "{\"schema\": 2, \"entries\": []}",
        ] {
            fs::write(store.file(), bad).unwrap();
            assert!(store.load().is_err(), "{bad:?} was accepted");
        }
    }
}
