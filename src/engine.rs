//! The reconciliation: compares what should be there with what is, and closes the gap.
//!
//! [`plan`] decides and changes nothing. [`apply`] carries the plan out.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

use crate::{
    fsutil,
    platform::{Artifact, BundleInfo, Content, Platform},
    state::{Entry, Kind, Pending, Store},
    version,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnDisk {
    Missing,
    File {
        hash: String,
    },
    Bundle(BundleInfo),
    /// A symlink, whatever it points to.
    Symlink,
    Other,
}

pub fn inspect(platform: &dyn Platform, path: &Path) -> Result<OnDisk> {
    let read = || -> Result<OnDisk> {
        let kind = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata.file_type(),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(OnDisk::Missing),
            Err(error) => return Err(error.into()),
        };
        Ok(if kind.is_symlink() {
            OnDisk::Symlink
        } else if kind.is_file() {
            OnDisk::File {
                hash: fsutil::sha256(&fs::read(path)?),
            }
        } else if kind.is_dir() && path.extension().is_some_and(|e| e == "app") {
            OnDisk::Bundle(platform.inspect_bundle(path)?)
        } else {
            OnDisk::Other
        })
    };
    read().with_context(|| format!("cannot read {}", path.display()))
}

/// What the sync found out about the installed tools.
#[derive(Debug, Default)]
pub struct Installed {
    /// Every tool mise has installed, by mise name.
    pub tools: BTreeSet<String>,
    /// Packages whose desired artifacts are known.
    pub resolved: BTreeSet<String>,
    /// Packages that are installed, but whose sidecar can't be used.
    pub failed: BTreeSet<String>,
    /// Without the registry's index: names after `aqua:` whose package isn't known. Any of them
    /// may be a new name for an app that reel placed under another one.
    pub unmapped: BTreeSet<String>,
    /// In a `postinstall` hook, the list of tools can be incomplete. See [`crate::mise::Inventory`].
    pub incomplete: bool,
}

impl Installed {
    /// The app is still installed, but reel doesn't know what it should look like.
    fn is_unclear(&self, entry: &Entry) -> bool {
        !self.resolved.contains(&entry.package)
            && (self.failed.contains(&entry.package)
                || self.tools.contains(&entry.tool)
                || self
                    .unmapped
                    .iter()
                    .any(|name| *name == entry.package || !name.contains('/')))
    }

    /// The tool isn't in the list, but that doesn't mean yet that it is gone.
    fn may_be_missing(&self, entry: &Entry) -> bool {
        self.incomplete
            && !self.resolved.contains(&entry.package)
            && !self.tools.contains(&entry.tool)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// `new` means that reel doesn't own the path yet, and that nothing is there.
    Place {
        artifact: Artifact,
        new: bool,
    },
    /// The file is fine, only its record changes.
    Record(Entry),
    Remove(Entry),
    /// The file is already gone.
    Forget(Entry),
}

#[derive(Debug, Default)]
pub struct Plan {
    pub ops: Vec<Op>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

pub fn plan(
    owned: &[Entry],
    desired: Vec<Artifact>,
    installed: &Installed,
    inspect: impl Fn(&Path) -> Result<OnDisk>,
) -> Plan {
    let mut plan = Plan::default();
    let owned: BTreeMap<&Path, &Entry> = owned.iter().map(|e| (e.path.as_path(), e)).collect();

    let mut unclear = BTreeSet::new();
    for entry in owned.values().filter(|e| installed.is_unclear(e)) {
        if unclear.insert(&entry.package) {
            plan.warnings.push(format!(
                "keeping the desktop entries of {} as they are, because its reel-registry entry can't be used",
                entry.package
            ));
        }
    }

    let desired = settle_claims(&owned, desired, installed, &mut plan.warnings);

    for entry in owned.values() {
        if desired.contains_key(&entry.path)
            || installed.is_unclear(entry)
            || installed.may_be_missing(entry)
        {
            continue;
        }
        match inspect(&entry.path) {
            Ok(disk) => plan_removal(entry, disk, &mut plan),
            Err(error) => plan.errors.push(format!("{error:#}")),
        }
    }
    for (path, artifact) in desired {
        match inspect(&path) {
            Ok(disk) => plan_placement(
                owned.get(path.as_path()).copied(),
                artifact,
                disk,
                &mut plan,
            ),
            Err(error) => plan.errors.push(format!("{error:#}")),
        }
    }
    plan
}

/// The disk of a Mac usually ignores case, so `disktree.app` and `Disktree.app` are one app there.
/// Gives an owned bundle the spelling that is wanted now, so that [`plan`] sees a replacement.
/// `is_same` tells whether two paths lead to the same thing on the disk.
pub fn follow_spelling(
    owned: &mut [Entry],
    desired: &[Artifact],
    is_same: impl Fn(&Path, &Path) -> bool,
) {
    let mut taken: BTreeSet<PathBuf> = owned.iter().map(|e| e.path.clone()).collect();
    for entry in owned.iter_mut().filter(|e| e.kind == Kind::Bundle) {
        if desired.iter().any(|a| a.path == entry.path) {
            continue;
        }
        let new = desired
            .iter()
            .filter(|a| {
                matches!(a.content, Content::Bundle { .. })
                    && a.path.parent() == entry.path.parent()
                    && !taken.contains(&a.path)
                    && is_same(&a.path, &entry.path)
            })
            .min_by_key(|a| a.package != entry.package);
        if let Some(new) = new {
            entry.path.clone_from(&new.path);
            taken.insert(new.path.clone());
        }
    }
}

/// Gives every path to one package: to its current owner, or else to the first by name.
fn settle_claims(
    owned: &BTreeMap<&Path, &Entry>,
    mut desired: Vec<Artifact>,
    installed: &Installed,
    warnings: &mut Vec<String>,
) -> BTreeMap<PathBuf, Artifact> {
    let owner = |path: &Path| owned.get(path).map(|e| e.package.as_str());
    desired.sort_by_cached_key(|a| {
        (
            owner(&a.path) != Some(a.package.as_str()),
            a.package.clone(),
        )
    });
    let mut claims = BTreeMap::<PathBuf, Artifact>::new();
    for artifact in desired {
        let holder = match (
            claims.get(&artifact.path),
            owned.get(artifact.path.as_path()),
        ) {
            (Some(other), _) if *other == artifact => continue,
            (Some(other), _) => Some(&other.package),
            (None, Some(entry)) if installed.is_unclear(entry) => Some(&entry.package),
            _ => None,
        };
        match holder {
            Some(holder) => warnings.push(format!(
                "skipping {} of {}, because {holder} already uses that path",
                artifact.path.display(),
                artifact.package
            )),
            None => {
                claims.insert(artifact.path.clone(), artifact);
            }
        }
    }
    claims
}

fn plan_removal(entry: &Entry, disk: OnDisk, plan: &mut Plan) {
    let ours = match (&disk, entry.kind) {
        (OnDisk::Missing, _) => {
            plan.ops.push(Op::Forget(entry.clone()));
            return;
        }
        (OnDisk::File { hash }, Kind::File) => entry.wrote(hash),
        // The hash doesn't matter, because an app may have updated itself.
        (OnDisk::Bundle(bundle), Kind::Bundle) => entry.is_app(bundle.bundle_id.as_deref()),
        _ => false,
    };
    if ours {
        plan.ops.push(Op::Remove(entry.clone()));
    } else {
        let reason = match entry.kind {
            Kind::File => "it was changed by hand",
            Kind::Bundle => "it isn't the app that reel placed",
        };
        plan.warnings.push(format!(
            "{} is no longer needed, but {reason}. Delete it yourself if you don't want it",
            entry.path.display()
        ));
    }
}

fn plan_placement(owned: Option<&Entry>, artifact: Artifact, disk: OnDisk, plan: &mut Plan) {
    let path = artifact.path.display();
    let Some(owned) = owned else {
        if disk == OnDisk::Missing {
            plan.ops.push(Op::Place {
                artifact,
                new: true,
            });
        } else {
            plan.warnings.push(format!(
                "skipping {path} of {}, because reel didn't create the one that is there",
                artifact.package
            ));
        }
        return;
    };
    let wanted = artifact.entry();
    let record = |entry: Entry, plan: &mut Plan| {
        if entry != *owned {
            plan.ops.push(Op::Record(entry));
        }
    };
    let blocked = match (&artifact.content, disk) {
        (Content::File(_), OnDisk::File { hash }) if hash == wanted.hash => {
            return record(wanted, plan);
        }
        (Content::Bundle { .. }, OnDisk::Bundle(bundle)) if bundle.hash == wanted.hash => {
            return record(wanted, plan);
        }
        (_, OnDisk::Missing) => false,
        (Content::File(_), OnDisk::File { .. } | OnDisk::Symlink) => false,
        (
            Content::Bundle {
                version: source, ..
            },
            OnDisk::Bundle(bundle),
        ) if owned.is_app(bundle.bundle_id.as_deref()) => {
            // Something reel wrote itself is replaced even by an older version, for example
            // after a yank. So is the app of another package that had this path before.
            let updated_itself = owned.package == artifact.package
                && !owned.wrote(&bundle.hash)
                && is_newer(bundle.version.as_deref(), source.as_deref());
            if updated_itself {
                return record(
                    Entry {
                        hash: owned.hash.clone(),
                        bundle_id: owned.bundle_id.clone(),
                        pending: owned.pending.clone(),
                        ..wanted
                    },
                    plan,
                );
            }
            false
        }
        _ => true,
    };
    if blocked {
        plan.warnings.push(format!(
            "skipping {path} of {}, because something else has taken its place",
            artifact.package
        ));
    } else {
        plan.ops.push(Op::Place {
            artifact,
            new: false,
        });
    }
}

/// Compares two `CFBundleShortVersionString`s.
pub fn is_newer(on_disk: Option<&str>, source: Option<&str>) -> bool {
    matches!((on_disk, source), (Some(a), Some(b)) if version::is_newer(a, b))
}

#[derive(Debug, Default)]
pub struct Report {
    pub placed: Vec<PathBuf>,
    pub removed: Vec<PathBuf>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

impl Report {
    pub fn print(&self) {
        for path in &self.removed {
            println!("reel: removed {}", path.display());
        }
        for path in &self.placed {
            println!("reel: wrote {}", path.display());
        }
        for warning in &self.warnings {
            eprintln!("reel: warning: {warning}");
        }
        for error in &self.errors {
            eprintln!("reel: error: {error}");
        }
        let quiet = self.warnings.is_empty() && self.errors.is_empty();
        if quiet && self.placed.is_empty() && self.removed.is_empty() {
            println!("reel: everything is up to date");
        }
    }
}

/// Carries out the plan. The caller holds the lock. An error in one file doesn't stop the others.
pub fn apply(
    store: &Store,
    platform: &dyn Platform,
    owned: Vec<Entry>,
    plan: Plan,
) -> Result<Report> {
    let mut report = Report {
        warnings: plan.warnings,
        errors: plan.errors,
        ..Report::default()
    };
    let mut entries: BTreeMap<PathBuf, Entry> =
        owned.into_iter().map(|e| (e.path.clone(), e)).collect();
    let mut saved = entries.clone();
    let mut save = |entries: &BTreeMap<PathBuf, Entry>| {
        if *entries != saved {
            store.save(&entries.values().cloned().collect::<Vec<_>>())?;
            saved.clone_from(entries);
        }
        anyhow::Ok(())
    };
    let roots = platform.managed_roots();

    let mut place = Vec::new();
    let mut remove = Vec::new();
    for op in plan.ops {
        match op {
            Op::Record(entry) => {
                entries.insert(entry.path.clone(), entry);
            }
            Op::Forget(entry) => {
                entries.remove(&entry.path);
            }
            Op::Remove(entry) => remove.push(entry),
            Op::Place { artifact, new } => {
                if let Err(error) = check_managed(&roots, &artifact.path) {
                    report.errors.push(format!("{error:#}"));
                    continue;
                }
                if new {
                    // Before the file exists. After a crash, reel still knows that it's its own.
                    entries.insert(artifact.path.clone(), artifact.entry());
                } else if let Some(entry) = entries.get_mut(&artifact.path) {
                    // After a crash, the file may have the old or the new content.
                    let Entry {
                        hash, bundle_id, ..
                    } = artifact.entry();
                    entry.pending = Some(Pending { hash, bundle_id });
                }
                place.push((artifact, new));
            }
        }
    }
    save(&entries)?;

    for entry in remove {
        match remove_entry(platform, &roots, &entry) {
            Ok(()) => {
                entries.remove(&entry.path);
                report.removed.push(entry.path);
            }
            Err(error) => report.errors.push(format!("{error:#}")),
        }
    }
    place.sort_by_key(|(artifact, _)| roots.iter().position(|r| artifact.path.starts_with(r)));
    for (artifact, new) in place {
        let result = match &artifact.content {
            Content::File(bytes) => fsutil::write_atomic(&artifact.path, bytes, 0o644, !new),
            Content::Bundle { source, .. } => platform
                .place_bundle(source, &artifact.path, !new)
                .with_context(|| format!("cannot write {}", artifact.path.display())),
        };
        match result {
            Ok(()) => {
                entries.insert(artifact.path.clone(), artifact.entry());
                report.placed.push(artifact.path);
            }
            Err(error) => {
                report.errors.push(format!("{error:#}"));
                if new {
                    entries.remove(&artifact.path);
                }
            }
        }
    }
    save(&entries)?;

    if !report.placed.is_empty() || !report.removed.is_empty() {
        report.warnings.extend(platform.after_sync(&report.placed));
    }
    Ok(report)
}

fn check_managed(roots: &[PathBuf], path: &Path) -> Result<()> {
    let plain = !path.components().any(|c| c == Component::ParentDir);
    ensure!(
        plain && roots.iter().any(|r| path != r && path.starts_with(r)),
        "{} is outside the folders reel manages",
        path.display()
    );
    Ok(())
}

fn remove_entry(platform: &dyn Platform, roots: &[PathBuf], entry: &Entry) -> Result<()> {
    let roots: Vec<_> = roots.iter().chain(&entry.root).cloned().collect();
    check_managed(&roots, &entry.path)?;
    match entry.kind {
        Kind::File => fs::remove_file(&entry.path).map_err(Into::into),
        Kind::Bundle => platform.remove_bundle(&entry.path),
    }
    .with_context(|| format!("cannot remove {}", entry.path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact(path: &str, package: &str, text: &str) -> Artifact {
        Artifact {
            path: path.into(),
            root: "/m".into(),
            content: Content::File(text.into()),
            package: package.into(),
            tool: format!("aqua:{package}"),
            version: "1".into(),
        }
    }

    fn installed(resolved: &[&str]) -> Installed {
        Installed {
            tools: resolved.iter().map(|p| format!("aqua:{p}")).collect(),
            resolved: resolved.iter().map(|p| p.to_string()).collect(),
            ..Installed::default()
        }
    }

    fn disk(text: &str) -> OnDisk {
        OnDisk::File {
            hash: fsutil::sha256(text.as_bytes()),
        }
    }

    /// Plans with the same thing at every path.
    fn run(
        owned: &[Entry],
        desired: &[Artifact],
        installed: &Installed,
        on_disk: OnDisk,
    ) -> (Vec<Op>, usize) {
        let plan = plan(owned, desired.to_vec(), installed, |_| Ok(on_disk.clone()));
        assert!(plan.errors.is_empty());
        (plan.ops, plan.warnings.len())
    }

    #[test]
    fn placing_files() {
        let a = artifact("/m/a", "o/a", "new");
        let old = artifact("/m/a", "o/a", "old").entry();
        let here = installed(&["o/a"]);
        let place = |new| {
            vec![Op::Place {
                artifact: a.clone(),
                new,
            }]
        };
        let desired = [a.clone()];

        assert_eq!(run(&[], &desired, &here, OnDisk::Missing), (place(true), 0));
        // Not ours, even if the content is the same.
        for foreign in [disk("theirs"), disk("new"), OnDisk::Symlink, OnDisk::Other] {
            assert_eq!(run(&[], &desired, &here, foreign), (vec![], 1));
        }

        let owned = [old.clone()];
        // Outdated, edited by hand, replaced by a link, or deleted.
        for state in [
            disk("old"),
            disk("edited"),
            OnDisk::Symlink,
            OnDisk::Missing,
        ] {
            assert_eq!(run(&owned, &desired, &here, state), (place(false), 0));
        }
        assert_eq!(run(&owned, &desired, &here, OnDisk::Other), (vec![], 1));
        // Written before a crash, but not recorded.
        assert_eq!(
            run(&owned, &desired, &here, disk("new")),
            (vec![Op::Record(a.entry())], 0)
        );
        assert_eq!(run(&[a.entry()], &desired, &here, disk("new")), (vec![], 0));
    }

    #[test]
    fn removing_files() {
        let entry = artifact("/m/a", "o/a", "old").entry();
        let owned = [entry.clone()];
        // The tool is gone, or its current version no longer needs the file.
        for installed in [installed(&[]), installed(&["o/a"])] {
            let run = |disk| run(&owned, &[], &installed, disk);
            assert_eq!(run(disk("old")), (vec![Op::Remove(entry.clone())], 0));
            assert_eq!(run(OnDisk::Missing), (vec![Op::Forget(entry.clone())], 0));
            assert_eq!(run(disk("edited")), (vec![], 1));
            assert_eq!(run(OnDisk::Symlink), (vec![], 1));
        }
    }

    #[test]
    fn an_interrupted_upgrade_can_be_removed() {
        let mut entry = artifact("/m/a", "o/a", "old").entry();
        entry.pending = Some(Pending {
            hash: fsutil::sha256(b"new"),
            bundle_id: None,
        });
        let run = |disk| run(std::slice::from_ref(&entry), &[], &installed(&[]), disk);
        for state in [disk("old"), disk("new")] {
            assert_eq!(run(state), (vec![Op::Remove(entry.clone())], 0));
        }
        assert_eq!(run(disk("edited")), (vec![], 1));
    }

    #[test]
    fn unclear_apps_are_left_alone() {
        let entry = artifact("/m/a", "o/a", "old").entry();
        let failed = Installed {
            failed: ["o/a".to_owned()].into(),
            ..Installed::default()
        };
        // The registry can't be read, or doesn't list the package any more.
        let unlisted = Installed {
            tools: [entry.tool.clone()].into(),
            ..Installed::default()
        };
        for installed in [failed, unlisted] {
            assert_eq!(
                run(std::slice::from_ref(&entry), &[], &installed, disk("old")),
                (vec![], 1)
            );
            // Nobody else gets the path either.
            let mut both = installed;
            both.resolved.insert("o/b".into());
            let other = artifact("/m/a", "o/b", "b");
            assert_eq!(
                run(std::slice::from_ref(&entry), &[other], &both, disk("old")),
                (vec![], 2)
            );
        }
    }

    #[test]
    fn two_packages_with_one_path() {
        let (a, b) = (artifact("/m/x", "o/a", "a"), artifact("/m/x", "o/b", "b"));
        let both = installed(&["o/a", "o/b"]);
        let desired = [b.clone(), a.clone()];
        let (ops, warnings) = run(&[], &desired, &both, OnDisk::Missing);
        assert_eq!(warnings, 1);
        assert_eq!(
            ops,
            [Op::Place {
                artifact: a.clone(),
                new: true
            }]
        );

        // The current owner keeps it.
        assert_eq!(run(&[b.entry()], &desired, &both, disk("b")), (vec![], 1));
        // Once the owner is gone, the other one takes over.
        let (ops, warnings) = run(
            &[b.entry()],
            std::slice::from_ref(&a),
            &installed(&["o/a"]),
            disk("b"),
        );
        assert_eq!(warnings, 0);
        assert_eq!(
            ops,
            [Op::Place {
                artifact: a.clone(),
                new: false
            }]
        );
        // The same file twice in one app is fine.
        let twice = [a.clone(), a];
        let (ops, warnings) = run(&[], &twice, &installed(&["o/a"]), OnDisk::Missing);
        assert_eq!((ops.len(), warnings), (1, 0));
    }

    #[test]
    fn bundles() {
        let bundle = |version: &str| Artifact {
            path: "/m/X.app".into(),
            root: "/m".into(),
            content: Content::Bundle {
                source: "/i/X.app".into(),
                hash: format!("hash {version}"),
                bundle_id: Some("x".into()),
                version: Some(version.into()),
            },
            package: "o/x".into(),
            tool: "aqua:x".into(),
            version: version.into(),
        };
        let on_disk = |id: Option<&str>, version: &str| {
            OnDisk::Bundle(BundleInfo {
                hash: format!("hash {version}"),
                bundle_id: id.map(Into::into),
                version: Some(version.into()),
            })
        };
        let owned = [bundle("1.0").entry()];
        let here = installed(&["o/x"]);
        let gone = Installed::default();
        let next = [bundle("1.1")];
        let place = vec![Op::Place {
            artifact: bundle("1.1"),
            new: false,
        }];
        let x = Some("x");

        assert_eq!(
            run(&owned, &next, &here, on_disk(x, "1.0")),
            (place.clone(), 0)
        );
        assert_eq!(
            run(&owned, &next, &here, on_disk(x, "0.9")),
            (place.clone(), 0)
        );
        assert_eq!(run(&owned, &next, &here, OnDisk::Missing), (place, 0));
        assert_eq!(
            run(&owned, &next, &here, on_disk(x, "1.1")),
            (vec![Op::Record(bundle("1.1").entry())], 0)
        );
        // It updated itself past mise: leave it, and remember mise's version.
        let ahead = Entry {
            hash: "hash 1.0".into(),
            ..bundle("1.1").entry()
        };
        assert_eq!(
            run(&owned, &next, &here, on_disk(x, "2.0")),
            (vec![Op::Record(ahead.clone())], 0)
        );
        assert_eq!(run(&[ahead], &next, &here, on_disk(x, "2.0")), (vec![], 0));
        // reel placed the newer one itself, and mise went back, for example after a yank.
        let back = [bundle("0.9")];
        let place_back = vec![Op::Place {
            artifact: bundle("0.9"),
            new: false,
        }];
        assert_eq!(
            run(&owned, &back, &here, on_disk(x, "1.0")),
            (place_back.clone(), 0)
        );
        let mut interrupted = bundle("0.8").entry();
        interrupted.pending = Some(Pending {
            hash: "hash 1.0".into(),
            bundle_id: x.map(Into::into),
        });
        assert_eq!(
            run(&[interrupted], &back, &here, on_disk(x, "1.0")),
            (place_back, 0)
        );

        // The bundle's own version is stuck above the release tags.
        let stuck = |tag: &str| {
            let mut artifact = bundle("1.0");
            artifact.version = tag.into();
            if let Content::Bundle { hash, .. } = &mut artifact.content {
                *hash = format!("hash of {tag}");
            }
            artifact
        };
        let placed = OnDisk::Bundle(BundleInfo {
            hash: "hash of 0.1".into(),
            bundle_id: x.map(Into::into),
            version: Some("1.0".into()),
        });
        let (ops, _) = run(&[stuck("0.1").entry()], &[stuck("0.2")], &here, placed);
        assert!(matches!(ops[..], [Op::Place { .. }]));

        // Another package takes over the path, even from an app that updated itself.
        let mut fork = bundle("0.5");
        fork.package = "o/fork".into();
        let (ops, _) = run(
            &owned,
            std::slice::from_ref(&fork),
            &installed(&["o/fork"]),
            on_disk(x, "2.0"),
        );
        assert_eq!(
            ops,
            [Op::Place {
                artifact: fork,
                new: false
            }]
        );

        // Another app, or none that can be identified.
        for id in [Some("y"), None] {
            assert_eq!(run(&owned, &next, &here, on_disk(id, "0")), (vec![], 1));
            assert_eq!(run(&owned, &[], &gone, on_disk(id, "1.0")), (vec![], 1));
        }
        // Removal goes by the ID, so an app that updated itself goes away too.
        assert_eq!(
            run(&owned, &[], &gone, on_disk(x, "2.0")),
            (vec![Op::Remove(owned[0].clone())], 0)
        );
    }

    #[test]
    fn a_new_spelling_is_a_replacement() {
        let bundle = |name: &str, package: &str, hash: &str| Artifact {
            content: Content::Bundle {
                source: "/i".into(),
                hash: hash.into(),
                bundle_id: Some("x".into()),
                version: None,
            },
            ..artifact(&format!("/m/{name}"), package, "")
        };
        let old = bundle("disktree.app", "o/x", "old");
        let new = bundle("Disktree.app", "o/x", "new");
        let ignores_case = |a: &Path, b: &Path| {
            a.to_str().unwrap().to_lowercase() == b.to_str().unwrap().to_lowercase()
        };
        let follow = |desired: &[Artifact], is_same: &dyn Fn(&Path, &Path) -> bool| {
            let mut owned = [old.entry()];
            follow_spelling(&mut owned, desired, is_same);
            owned
        };

        let owned = follow(std::slice::from_ref(&new), &ignores_case);
        let disk = OnDisk::Bundle(BundleInfo {
            hash: "old".into(),
            bundle_id: Some("x".into()),
            version: None,
        });
        assert_eq!(
            run(
                &owned,
                std::slice::from_ref(&new),
                &installed(&["o/x"]),
                disk
            ),
            (
                vec![Op::Place {
                    artifact: new.clone(),
                    new: false
                }],
                0
            )
        );
        // Two different apps on a disk that respects case.
        assert_eq!(
            follow(std::slice::from_ref(&new), &|_, _| false)[0].path,
            old.path
        );
        // The old spelling is still wanted.
        assert_eq!(
            follow(&[new.clone(), old.clone()], &ignores_case)[0].path,
            old.path
        );
        // The app's own package comes first.
        let other = bundle("DISKTREE.app", "o/a", "other");
        assert_eq!(
            follow(&[other, new.clone()], &ignores_case)[0].path,
            new.path
        );
    }

    #[test]
    fn only_managed_folders() {
        let roots = [PathBuf::from("/m")];
        assert!(check_managed(&roots, Path::new("/m/a/b")).is_ok());
        for path in ["/m", "/mm/a", "/m/../etc/x", "/etc/x"] {
            assert!(check_managed(&roots, Path::new(path)).is_err(), "{path}");
        }
    }
}
