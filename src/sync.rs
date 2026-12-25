//! `reel desktop sync`

use std::env::consts::ARCH;

use anyhow::{Context, Result};

use crate::{
    engine::{self, Installed, Report},
    mise::InstalledTool,
    platform::Platform,
    registry::Registry,
    sidecar::Sidecar,
    state::Store,
};

/// `inventory` runs under the lock. When several hooks run at once, the last one therefore sees
/// what all of them installed.
pub fn sync(
    store: &Store,
    registry: &Registry,
    platform: &dyn Platform,
    inventory: impl FnOnce() -> Result<Vec<InstalledTool>>,
) -> Result<Report> {
    let _lock = store.lock()?;
    let owned = store.load()?;
    let tools = inventory()?;

    let mut installed = Installed {
        tools: tools.iter().map(|tool| tool.name.clone()).collect(),
        ..Installed::default()
    };
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    let mut desired = Vec::new();
    let mut names = Vec::new();

    let mut resolved = Vec::new();
    if tools.iter().any(|tool| tool.name.starts_with("aqua:")) {
        match registry.index() {
            Ok(index) => resolved = index.resolve(&tools),
            Err(error) => errors.push(format!("{error:#}")),
        }
    }
    for item in resolved {
        let package = item.package.to_string();
        let mut artifacts = || {
            let Some(text) = registry.sidecar(&item.package)? else {
                return Ok(None);
            };
            let app = Sidecar::parse(&text)
                .context("invalid reel.toml")?
                .resolve(&item.tool, &item.package, registry, platform.os(), ARCH)?;
            if !platform.supported() {
                return Ok(Some(Vec::new()));
            }
            anyhow::Ok(Some(platform.artifacts(&app, &mut warnings)?))
        };
        let result = artifacts();
        match result {
            Ok(Some(artifacts)) => {
                desired.extend(artifacts);
                installed.resolved.insert(package);
                names.push(item.tool.name);
            }
            // Not a desktop app, for example reel itself.
            Ok(None) => {}
            Err(error) => {
                errors.push(format!("{package}: {error:#}"));
                installed.failed.insert(package);
            }
        }
    }
    warnings.extend(registry.take_warnings());

    let mut report = if platform.supported() {
        let plan = engine::plan(&owned, desired, &installed, |path| {
            engine::inspect(platform, path)
        });
        engine::apply(store, platform, owned, plan)?
    } else {
        let names = if names.is_empty() {
            "none".to_owned()
        } else {
            names.join(", ")
        };
        Report {
            notes: vec![format!(
                "desktop integration isn't available on this platform yet, so nothing was changed (installed apps: {names})"
            )],
            ..Report::default()
        }
    };
    report.warnings.splice(0..0, warnings);
    report.errors.splice(0..0, errors);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicUsize, Ordering},
        thread,
    };

    use super::*;
    use crate::{
        platform::testing::{TestPlatform, write_bundle},
        registry::Source,
        sidecar::Os,
    };

    /// A registry with the packages `o/one` (alias `one`) and `o/two` (alias `two`), and installs.
    struct World {
        _temp: tempfile::TempDir,
        base: PathBuf,
        platform: TestPlatform,
        store: Store,
    }

    impl World {
        fn new(os: Os) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let base = temp.path().canonicalize().unwrap();
            let world = Self {
                platform: TestPlatform::new(os, base.join("desktop")),
                store: Store::new(base.join("state")),
                base,
                _temp: temp,
            };
            world.write(
                "registry/registry.yaml",
                "packages:
  - {repo_owner: o, repo_name: one, aliases: [{name: one}]}
  - {repo_owner: o, repo_name: two, aliases: [{name: two}]}",
            );
            for name in ["one", "two"] {
                world.write(
                    &format!("registry/pkgs/o/{name}/reel.toml"),
                    &format!(
                        "app_id = '{name}'\n[linux.desktop]\nfile = 'app.desktop'\n[macos]\napp = '{name}.app'"
                    ),
                );
            }
            world
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.base.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn install(&self, name: &str, version: &str) -> InstalledTool {
            let dir = format!("installs/{}/{version}", name.replace([':', '/'], "-"));
            self.write(&format!("{dir}/app.desktop"), &format!("Name={name}\n"));
            let short = name.rsplit([':', '/']).next().unwrap();
            write_bundle(
                &self.base.join(&dir).join(format!("{short}.app")),
                short,
                version,
            );
            InstalledTool {
                name: name.into(),
                version: version.into(),
                install_path: self.base.join(dir),
            }
        }

        fn sync(&self, tools: &[InstalledTool]) -> Report {
            let registry = Registry::new(
                Source::Local(self.base.join("registry")),
                Path::new("/unused"),
            );
            sync(
                &self.store,
                &registry,
                &self.platform,
                || Ok(tools.to_vec()),
            )
            .unwrap()
        }

        fn read(&self, name: &str) -> Option<String> {
            fs::read_to_string(self.platform.root.join(name)).ok()
        }
    }

    fn assert_quiet(report: &Report) {
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
    }

    #[test]
    fn install_upgrade_remove() {
        let world = World::new(Os::Linux);
        let one = world.install("aqua:one", "1.0");
        let two = world.install("aqua:two", "1.0");
        let node = world.install("node", "24");
        let tools = [one, two.clone(), node.clone()];

        let report = world.sync(&tools);
        assert_quiet(&report);
        assert_eq!(report.placed.len(), 2);
        let owned = world.store.load().unwrap();
        assert_eq!(owned[0].package, "o/one");
        assert_eq!(owned[0].tool, "aqua:one");

        // Nothing changes the second time.
        let report = world.sync(&tools);
        assert_quiet(&report);
        assert!(report.placed.is_empty() && report.removed.is_empty());
        assert_eq!(world.platform.refreshed.get(), 1);
        assert_eq!(world.store.load().unwrap(), owned);

        // An edit is overwritten.
        fs::write(world.platform.root.join("two.desktop"), "edited").unwrap();
        assert_eq!(world.sync(&tools).placed.len(), 1);

        let one = world.install("aqua:one", "1.1");
        world.sync(&[one, two.clone()]);
        assert!(world.read("one.desktop").unwrap().contains("Version=1.1"));

        let report = world.sync(&[two, node]);
        assert_eq!(report.removed, [world.platform.root.join("one.desktop")]);
        assert_eq!(world.read("one.desktop"), None);
        assert_eq!(world.store.load().unwrap().len(), 1);
    }

    #[test]
    fn both_names_give_one_entry() {
        let world = World::new(Os::Linux);
        let long = world.install("aqua:o/one", "1.0");
        let short = world.install("aqua:one", "1.0");
        world.sync(std::slice::from_ref(&long));
        assert_eq!(world.store.load().unwrap()[0].tool, "aqua:o/one");
        assert_quiet(&world.sync(&[long.clone(), short]));
        let owned = world.store.load().unwrap();
        assert_eq!(owned.len(), 1);
        assert_eq!(owned[0].tool, "aqua:one");
        assert_quiet(&world.sync(&[long]));
        assert_eq!(world.store.load().unwrap()[0].tool, "aqua:o/one");
    }

    #[test]
    fn foreign_files_are_never_touched() {
        let world = World::new(Os::Linux);
        world.write("desktop/one.desktop", "theirs");
        let one = world.install("aqua:one", "1.0");
        assert_eq!(world.sync(&[one]).warnings.len(), 1);
        world.sync(&[]);
        assert_eq!(world.read("one.desktop").unwrap(), "theirs");
        assert!(world.store.load().unwrap().is_empty());
    }

    #[test]
    fn edited_files_survive_removal_and_are_taken_over_again() {
        let world = World::new(Os::Linux);
        let one = world.install("aqua:one", "1.0");
        world.sync(std::slice::from_ref(&one));
        world.write("desktop/one.desktop", "edited");
        assert_eq!(world.sync(&[]).warnings.len(), 1);
        assert_eq!(world.read("one.desktop").unwrap(), "edited");
        assert_quiet(&world.sync(&[one]));
        assert!(world.read("one.desktop").unwrap().contains("Name=aqua:one"));
    }

    #[test]
    fn an_unusable_registry_removes_nothing() {
        let world = World::new(Os::Linux);
        let tools = [
            world.install("aqua:one", "1.0"),
            world.install("aqua:two", "1.0"),
        ];
        world.sync(&tools);
        let owned = world.store.load().unwrap();

        // One broken sidecar doesn't stop the other app.
        world.write("registry/pkgs/o/one/reel.toml", "app_id = 1");
        let next = [tools[0].clone(), world.install("aqua:two", "2.0")];
        let report = world.sync(&next);
        assert_eq!((report.errors.len(), report.placed.len()), (1, 1));
        assert!(world.read("one.desktop").is_some());

        // A sidecar that is gone, a package that is gone, and no registry at all.
        fs::remove_file(world.base.join("registry/pkgs/o/one/reel.toml")).unwrap();
        assert_eq!(world.sync(&next).warnings.len(), 1);
        world.write("registry/registry.yaml", "packages: []");
        assert_eq!(world.sync(&next).warnings.len(), 2);
        fs::remove_dir_all(world.base.join("registry")).unwrap();
        assert_eq!(world.sync(&next).errors.len(), 1);
        assert_eq!(world.store.load().unwrap().len(), owned.len());

        // But an app that isn't installed goes away even then.
        assert_eq!(world.sync(&next[..1]).removed.len(), 1);
    }

    #[test]
    fn a_failed_inventory_or_state_changes_nothing() {
        let world = World::new(Os::Linux);
        let one = world.install("aqua:one", "1.0");
        world.sync(std::slice::from_ref(&one));
        let registry = Registry::new(Source::Local("/missing".into()), Path::new("/unused"));
        let failing = || anyhow::bail!("mise failed");
        assert!(sync(&world.store, &registry, &world.platform, failing).is_err());
        fs::write(world.store.dir().join("owned.json"), "{").unwrap();
        assert!(sync(&world.store, &registry, &world.platform, || Ok(Vec::new())).is_err());
        assert!(world.read("one.desktop").is_some());
    }

    #[test]
    fn a_crash_before_writing_the_files_is_repaired() {
        let world = World::new(Os::Linux);
        let one = world.install("aqua:one", "1.0");
        world.sync(std::slice::from_ref(&one));
        // The state after the record was saved, but before the file was placed.
        fs::remove_file(world.platform.root.join("one.desktop")).unwrap();
        let report = world.sync(&[one]);
        assert_quiet(&report);
        assert_eq!(report.placed.len(), 1);
    }

    #[test]
    fn bundles() {
        let world = World::new(Os::Macos);
        let one = world.install("aqua:one", "1.0");
        assert_quiet(&world.sync(&[one]));
        assert_eq!(world.read("one.app/version").unwrap(), "1.0");
        let one = world.install("aqua:one", "1.1");
        world.sync(std::slice::from_ref(&one));
        assert_eq!(world.read("one.app/version").unwrap(), "1.1");
        // It updated itself: it stays, and still goes away with its tool.
        world.write("desktop/one.app/version", "2.0");
        assert_quiet(&world.sync(&[one]));
        assert_eq!(world.read("one.app/version").unwrap(), "2.0");
        assert_eq!(world.sync(&[]).removed.len(), 1);
        assert!(!world.platform.root.join("one.app").exists());
    }

    #[test]
    fn parallel_syncs_take_turns() {
        let world = World::new(Os::Linux);
        let tools = [
            world.install("aqua:one", "1.0"),
            world.install("aqua:two", "1.0"),
        ];
        let (base, active) = (&world.base, &AtomicUsize::new(0));
        thread::scope(|scope| {
            for i in 0..8 {
                // Half of the hooks started before the second app was there.
                let tools = &tools[..1 + i % 2];
                scope.spawn(move || {
                    let platform = TestPlatform::new(Os::Linux, base.join("desktop"));
                    let registry =
                        Registry::new(Source::Local(base.join("registry")), Path::new("/unused"));
                    let store = Store::new(base.join("state"));
                    let report = sync(&store, &registry, &platform, || {
                        assert_eq!(active.fetch_add(1, Ordering::SeqCst), 0);
                        thread::sleep(std::time::Duration::from_millis(5));
                        active.fetch_sub(1, Ordering::SeqCst);
                        Ok(tools.to_vec())
                    });
                    assert_quiet(&report.unwrap());
                });
            }
        });
        assert_quiet(&world.sync(&tools));
        assert_eq!(world.store.load().unwrap().len(), 2);
        assert!(world.read("one.desktop").is_some() && world.read("two.desktop").is_some());
    }
}
