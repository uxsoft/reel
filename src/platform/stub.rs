//! Stands in until the real backends exist.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use super::{Artifact, BundleInfo, Platform};
use crate::{
    doctor::Check,
    sidecar::{App, Os},
};

pub struct Stub;

impl Platform for Stub {
    fn os(&self) -> Os {
        if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            Os::Linux
        }
    }

    fn supported(&self) -> bool {
        false
    }

    fn managed_roots(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    fn artifacts(&self, _: &App, _: &mut Vec<String>) -> Result<Vec<Artifact>> {
        bail!("this platform isn't supported yet")
    }

    fn inspect_bundle(&self, _: &Path) -> Result<BundleInfo> {
        bail!("this platform isn't supported yet")
    }

    fn place_bundle(&self, _: &Path, _: &Path, _: bool) -> Result<()> {
        bail!("this platform isn't supported yet")
    }

    fn remove_bundle(&self, _: &Path) -> Result<()> {
        bail!("this platform isn't supported yet")
    }

    fn after_sync(&self) -> Vec<String> {
        Vec::new()
    }

    fn doctor(&self) -> Vec<Check> {
        vec![Check::warning(
            "desktop integration isn't available on this platform yet",
        )]
    }
}
