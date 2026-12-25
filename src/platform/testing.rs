//! A backend for tests. A bundle is a folder with the files `id` and `version`.

use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use super::{
    Artifact, BundleInfo, Content, Platform, clean_up_folder, remove_folder, replace_folder,
};
use crate::{
    doctor::Check,
    fsutil,
    sidecar::{App, Os},
    state::Entry,
};

pub struct TestPlatform {
    pub os: Os,
    pub root: PathBuf,
    /// How often [`Platform::after_sync`] ran.
    pub refreshed: Cell<u32>,
}

impl TestPlatform {
    pub fn new(os: Os, root: PathBuf) -> Self {
        Self {
            os,
            root,
            refreshed: Cell::new(0),
        }
    }
}

pub fn write_bundle(path: &Path, id: &str, version: &str) {
    fs::create_dir_all(path).unwrap();
    fs::write(path.join("id"), id).unwrap();
    fs::write(path.join("version"), version).unwrap();
}

impl Platform for TestPlatform {
    fn os(&self) -> Os {
        self.os
    }

    fn managed_roots(&self) -> Vec<PathBuf> {
        vec![self.root.clone()]
    }

    fn artifacts(&self, app: &App, _: &mut Vec<String>) -> Result<Vec<Artifact>> {
        let mut files = Vec::new();
        if let Some(desktop) = &app.linux.desktop {
            let mut text = fs::read_to_string(&desktop.source)?;
            text.push_str(&format!("X-Reel-Version={}\n", app.version));
            files.push((
                format!("{}.desktop", app.app_id),
                Content::File(text.into_bytes()),
            ));
        }
        for icon in &app.linux.icons {
            let bytes = fs::read(&icon.source)?;
            files.push((format!("{}/{}", icon.size, icon.name), Content::File(bytes)));
        }
        if let Some(source) = &app.bundle {
            let info = self.inspect_bundle(source)?;
            let name = source.file_name().context("no name")?.to_string_lossy();
            files.push((
                name.into_owned(),
                Content::Bundle {
                    source: source.clone(),
                    hash: info.hash,
                    bundle_id: info.bundle_id,
                    version: info.version,
                },
            ));
        }
        Ok(files
            .into_iter()
            .map(|(name, content)| Artifact::new(app, &self.root, name, content))
            .collect())
    }

    fn inspect_bundle(&self, path: &Path) -> Result<BundleInfo> {
        let read = |name| fs::read_to_string(path.join(name)).ok();
        let (bundle_id, version) = (read("id"), read("version"));
        Ok(BundleInfo {
            hash: fsutil::sha256(format!("{bundle_id:?} {version:?}").as_bytes()),
            bundle_id,
            version,
        })
    }

    fn place_bundle(&self, source: &Path, path: &Path, replace: bool) -> Result<()> {
        replace_folder(path, replace, |new| {
            fs::create_dir(new)?;
            for name in ["id", "version"] {
                fs::copy(source.join(name), new.join(name))?;
            }
            Ok(())
        })
    }

    fn remove_bundle(&self, path: &Path) -> Result<()> {
        remove_folder(path)
    }

    fn clean_up(&self, owned: &[Entry]) -> Vec<String> {
        clean_up_folder(&self.root, owned, |path| self.inspect_bundle(path))
    }

    fn after_sync(&self, _: &[PathBuf]) -> Vec<String> {
        self.refreshed.set(self.refreshed.get() + 1);
        Vec::new()
    }

    fn doctor(&self) -> Vec<Check> {
        Vec::new()
    }
}
