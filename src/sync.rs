//! `reel desktop sync`

use std::env::consts::ARCH;

use anyhow::{Context, Result};

use crate::{
    engine::{self, Installed, Report},
    fsutil,
    mise::Inventory,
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
    inventory: impl FnOnce() -> Result<Inventory>,
) -> Result<Report> {
    let _lock = store.lock()?;
    let mut owned = store.load()?;
    let Inventory { tools, incomplete } = inventory()?;

    let mut installed = Installed {
        tools: tools.iter().map(|tool| tool.name.clone()).collect(),
        incomplete,
        ..Installed::default()
    };
    let mut warnings = platform.clean_up(&owned);
    let mut errors = Vec::new();
    let mut desired = Vec::new();

    let mut resolved = Vec::new();
    if tools.iter().any(|tool| tool.name.starts_with("aqua:")) {
        match registry.index() {
            Ok(index) => resolved = index.resolve(&tools),
            Err(error) => {
                errors.push(format!("{error:#}"));
                // owned.json still knows the packages of the tools it lists.
                installed.unmapped = tools
                    .iter()
                    .filter(|tool| owned.iter().all(|entry| entry.tool != tool.name))
                    .filter_map(|tool| tool.name.strip_prefix("aqua:"))
                    .map(str::to_owned)
                    .collect();
            }
        }
    }
    for item in resolved {
        let package = item.package.to_string();
        let mut artifacts = || {
            let Some(text) = registry.sidecar(&item.package)? else {
                return Ok(None);
            };
            let sidecar = Sidecar::parse(&text).context("invalid reel.toml")?;
            sidecar.prepare(&item.tool, platform.os(), ARCH)?;
            let app = sidecar.resolve(&item.tool, &item.package, registry, platform.os(), ARCH)?;
            anyhow::Ok(Some(platform.artifacts(&app, &mut warnings)?))
        };
        let result = artifacts();
        match result {
            Ok(Some(artifacts)) => {
                desired.extend(artifacts);
                installed.resolved.insert(package);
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

    engine::follow_spelling(&mut owned, &desired, fsutil::is_same);
    let plan = engine::plan(&owned, desired, &installed, |path| {
        engine::inspect(platform, path)
    });
    let mut report = engine::apply(store, platform, owned, plan)?;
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
        mise::InstalledTool,
        platform::testing::{TestPlatform, write_bundle},
        registry::{Package, Source},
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
            self.sync_with(tools, false)
        }

        /// As a `postinstall` hook.
        fn hook(&self, tools: &[InstalledTool]) -> Report {
            self.sync_with(tools, true)
        }

        fn sync_with(&self, tools: &[InstalledTool], incomplete: bool) -> Report {
            let registry = Registry::new(
                Source::Local(self.base.join("registry")),
                Path::new("/unused"),
            );
            sync(&self.store, &registry, &self.platform, || {
                Ok(Inventory {
                    tools: tools.to_vec(),
                    incomplete,
                })
            })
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
    fn a_deb_is_unpacked_first() {
        use tar::EntryType::Regular;
        let world = World::new(Os::Linux);
        world.write(
            "registry/pkgs/o/one/reel.toml",
            "app_id = 'one'
[linux.deb]
file = 'one'
program = 'usr/bin/one'
[linux.desktop]
file = 'deb/usr/share/one.desktop'
[macos]
app = 'one.app'",
        );
        let one = world.install("aqua:one", "1.0");
        let package = crate::deb::testing::deb(&[
            ("./usr/bin/one", Regular, 0o755, "program"),
            ("./usr/share/one.desktop", Regular, 0o644, "Name=one\n"),
        ]);
        let saved = one.install_path.join("one");

        // A damaged download stops only this app.
        fs::write(&saved, &package[..100]).unwrap();
        let two = world.install("aqua:two", "1.0");
        let report = world.sync(&[one.clone(), two.clone()]);
        assert_eq!((report.errors.len(), report.placed.len()), (1, 1));

        fs::write(&saved, &package).unwrap();
        for _ in 0..2 {
            assert_quiet(&world.sync(&[one.clone(), two.clone()]));
            assert!(world.read("one.desktop").unwrap().contains("Name=one"));
            assert_eq!(fs::read_to_string(&saved).unwrap(), "program");
        }
        assert_eq!(world.sync(&[two]).removed.len(), 1);

        // On macOS the section doesn't count.
        let world = World::new(Os::Macos);
        let one = world.install("aqua:one", "1.0");
        world.write(
            "registry/pkgs/o/one/reel.toml",
            "app_id = 'one'\n[linux.deb]\nfile = 'one'\nprogram = 'x'\n[macos]\napp = 'one.app'",
        );
        assert_quiet(&world.sync(&[one]));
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
    fn a_new_name_without_the_index_removes_nothing() {
        let world = World::new(Os::Linux);
        let long = world.install("aqua:o/one", "1.0");
        let short = world.install("aqua:one", "1.0");
        let index = fs::read_to_string(world.base.join("registry/registry.yaml")).unwrap();
        for (before, after) in [(&long, &short), (&short, &long)] {
            world.sync(std::slice::from_ref(before));
            world.write("registry/registry.yaml", "{");
            let report = world.sync(std::slice::from_ref(after));
            assert_eq!((report.errors.len(), report.removed.len()), (1, 0));
            assert!(world.read("one.desktop").is_some());
            world.write("registry/registry.yaml", &index);
        }
        // Another long name can't be the same app.
        world.write("registry/registry.yaml", "{");
        let other = world.install("aqua:o/two", "1.0");
        assert_eq!(world.sync(&[other]).removed.len(), 1);
    }

    #[test]
    fn an_install_hook_removes_no_missing_apps() {
        let world = World::new(Os::Linux);
        let one = world.install("aqua:one", "1.0");
        let two = world.install("aqua:two", "1.0");
        // Two `mise use -g` at once: neither is in the config yet.
        assert_quiet(&world.hook(std::slice::from_ref(&one)));
        assert_quiet(&world.hook(std::slice::from_ref(&two)));
        assert!(world.read("one.desktop").is_some() && world.read("two.desktop").is_some());
        // Any other sync removes what is gone.
        assert_eq!(world.sync(&[two]).removed.len(), 1);
    }

    #[test]
    fn an_interrupted_upgrade_leaves_nothing_behind() {
        let world = World::new(Os::Linux);
        world.sync(&[world.install("aqua:one", "1.0")]);
        let state = world.base.join("state/owned.json");
        let desktop = world.platform.root.join("one.desktop");
        // The new content can't be written, so the record keeps what was about to happen.
        let old = fs::read(&desktop).unwrap();
        fs::remove_file(&desktop).unwrap();
        fs::remove_dir(&world.platform.root).unwrap();
        fs::write(&world.platform.root, "in the way").unwrap();
        let next = world.install("aqua:one", "1.1");
        let registry = Registry::new(Source::Local(world.base.join("registry")), Path::new("/x"));
        let app = Sidecar::parse("app_id = 'one'\n[linux.desktop]\nfile = 'app.desktop'")
            .unwrap()
            .resolve(
                &next,
                &Package::parse("o/one").unwrap(),
                &registry,
                Os::Linux,
                ARCH,
            )
            .unwrap();
        let artifact = world.platform.artifacts(&app, &mut Vec::new()).unwrap();
        let plan = engine::Plan {
            ops: vec![engine::Op::Place {
                artifact: artifact[0].clone(),
                new: false,
            }],
            ..engine::Plan::default()
        };
        let owned = world.store.load().unwrap();
        let report = engine::apply(&world.store, &world.platform, owned, plan).unwrap();
        assert_eq!(report.errors.len(), 1);
        assert!(fs::read_to_string(&state).unwrap().contains("pending"));

        fs::remove_file(&world.platform.root).unwrap();
        fs::create_dir(&world.platform.root).unwrap();
        fs::write(&desktop, &old).unwrap();
        assert_quiet(&world.sync(&[next]));
        assert!(!fs::read_to_string(&state).unwrap().contains("pending"));
        assert_eq!(world.sync(&[]).removed.len(), 1);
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
        assert!(
            sync(&world.store, &registry, &world.platform, || Ok(
                Inventory::default()
            ))
            .is_err()
        );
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

        // An install that fails halfway leaves nothing, and works the next time.
        let two = world.install("aqua:two", "1.0");
        fs::remove_file(two.install_path.join("two.app/version")).unwrap();
        assert_eq!(world.sync(std::slice::from_ref(&two)).errors.len(), 1);
        assert_eq!(fs::read_dir(&world.platform.root).unwrap().count(), 0);
        assert!(world.store.load().unwrap().is_empty());
        let two = world.install("aqua:two", "1.0");
        assert_quiet(&world.sync(&[two]));
        assert_eq!(world.read("two.app/version").unwrap(), "1.0");
    }

    #[test]
    fn leftovers_of_interrupted_syncs() {
        let world = World::new(Os::Macos);
        let one = world.install("aqua:one", "1.0");
        let tools = std::slice::from_ref(&one);
        world.sync(tools);
        let root = &world.platform.root;
        let names = || {
            let entries = fs::read_dir(root).unwrap();
            let mut names: Vec<_> = entries
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };

        // During a copy, during a removal, and after a replacement.
        write_bundle(&root.join(".reel-a/new"), "one", "1.0");
        write_bundle(&root.join(".reel-b/removed"), "two", "1.0");
        write_bundle(&root.join(".reel-c/old/one.app"), "one", "0.9");
        fs::create_dir(root.join(".reel-d")).unwrap();
        assert_quiet(&world.sync(tools));
        assert_eq!(names(), ["one.app"]);

        // Between the two renames, the previous app is only in the temporary folder.
        fs::create_dir_all(root.join(".reel-a/old")).unwrap();
        fs::rename(root.join("one.app"), root.join(".reel-a/old/one.app")).unwrap();
        let report = world.sync(tools);
        assert_quiet(&report);
        assert!(report.placed.is_empty(), "it wasn't put back");
        assert_eq!(names(), ["one.app"]);
        // Its tool can be gone by then.
        fs::create_dir_all(root.join(".reel-a/old")).unwrap();
        fs::rename(root.join("one.app"), root.join(".reel-a/old/one.app")).unwrap();
        assert_eq!(world.sync(&[]).removed.len(), 1);
        assert!(names().is_empty());

        // Never delete the previous app if something else has its place, or anything unknown.
        world.sync(tools);
        write_bundle(&root.join(".reel-a/old/one.app"), "one", "2.0");
        fs::remove_dir_all(root.join("one.app")).unwrap();
        write_bundle(&root.join("one.app"), "foreign", "1.0");
        world.write("desktop/.reel-b/notes", "mine");
        world.write("desktop/.reel-file", "mine");
        let warnings = world.sync(tools).warnings;
        assert_eq!(
            warnings.iter().filter(|w| w.contains("keeping")).count(),
            2,
            "{warnings:?}"
        );
        assert_eq!(names(), [".reel-a", ".reel-b", ".reel-file", "one.app"]);
        assert_eq!(world.read(".reel-a/old/one.app/version").unwrap(), "2.0");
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
                        Ok(Inventory {
                            tools: tools.to_vec(),
                            incomplete: false,
                        })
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
