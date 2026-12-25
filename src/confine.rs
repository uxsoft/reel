//! Keeps the paths a sidecar names inside the folder they belong to.

use std::{
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};

/// More than any icon theme needs. It also ends a walk through symlink loops.
const MAX_TREE_DEPTH: usize = 8;
const MAX_TREE_FILES: usize = 5000;

/// Rejects everything that isn't a plain relative path, without looking at the disk.
pub fn check_relative(path: &str) -> Result<()> {
    ensure!(!path.is_empty(), "empty path");
    ensure!(
        !path.chars().any(char::is_control),
        "control character in path {path:?}"
    );
    ensure!(
        !path.starts_with(['/', '\\']),
        "absolute path {path:?} isn't allowed"
    );
    ensure!(!has_scheme(path), "URL {path:?} isn't allowed");
    ensure!(!has_parent(path), "`..` isn't allowed in path {path:?}");
    Ok(())
}

pub fn has_parent(path: &str) -> bool {
    Path::new(path)
        .components()
        .any(|c| c == Component::ParentDir)
}

/// `scheme:` at the start, as in `https://…`.
fn has_scheme(path: &str) -> bool {
    path.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    })
}

/// Resolves `path` below `root`, following symlinks, and rejects it if it ends up outside.
pub fn confine(root: &Path, path: &str) -> Result<PathBuf> {
    check_relative(path)?;
    let root = canonical(root)?;
    inside(&root, &root.join(path))
}

fn canonical(path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path).with_context(|| format!("cannot find {}", path.display()))
}

fn inside(canonical_root: &Path, path: &Path) -> Result<PathBuf> {
    let resolved = canonical(path)?;
    if !resolved.starts_with(canonical_root) {
        bail!(
            "{} points outside {}",
            path.display(),
            canonical_root.display()
        );
    }
    Ok(resolved)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeFile {
    /// Where to read it.
    pub source: PathBuf,
    /// Its path relative to the tree.
    pub relative: PathBuf,
}

/// Lists every file in a folder below `root`, and checks each one like [`confine`] does.
pub fn confine_tree(root: &Path, path: &str) -> Result<Vec<TreeFile>> {
    let tree = confine(root, path)?;
    let root = canonical(root)?;
    let mut files = Vec::new();
    walk(&root, &tree, Path::new(""), 0, &mut files)?;
    files.sort_by(|a, b| a.relative.cmp(&b.relative));
    Ok(files)
}

fn walk(
    root: &Path,
    dir: &Path,
    relative: &Path,
    depth: usize,
    files: &mut Vec<TreeFile>,
) -> Result<()> {
    ensure!(
        depth <= MAX_TREE_DEPTH,
        "{} is nested too deeply",
        dir.display()
    );
    let entries = fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))?;
    for entry in entries {
        let entry = entry?;
        let source = inside(root, &entry.path())?;
        let relative = relative.join(entry.file_name());
        if source.is_dir() {
            walk(root, &source, &relative, depth + 1, files)?;
        } else {
            ensure!(source.is_file(), "{} isn't a file", source.display());
            ensure!(
                files.len() < MAX_TREE_FILES,
                "too many files in the icon tree"
            );
            files.push(TreeFile { source, relative });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    struct Fixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
    }

    /// `outside/secret` next to `install/app/file`.
    fn fixture() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        fs::create_dir_all(base.join("outside")).unwrap();
        fs::write(base.join("outside/secret"), "secret").unwrap();
        let root = base.join("install");
        fs::create_dir_all(root.join("app")).unwrap();
        fs::write(root.join("app/file"), "x").unwrap();
        Fixture { _temp: temp, root }
    }

    #[test]
    fn plain_paths_resolve() {
        let f = fixture();
        assert_eq!(
            confine(&f.root, "app/file").unwrap(),
            f.root.join("app/file")
        );
        assert_eq!(confine(&f.root, "./app").unwrap(), f.root.join("app"));
        // Two dots in a name aren't a parent folder.
        fs::write(f.root.join("a..b"), "x").unwrap();
        confine(&f.root, "a..b").unwrap();
        assert!(confine(&f.root, "missing").is_err());
    }

    #[test]
    fn lexical_escapes_are_rejected() {
        let f = fixture();
        for path in [
            "../outside/secret",
            "app/../../outside/secret",
            // Rejected even though it would stay inside.
            "app/../app/file",
            "..",
            "",
            "/etc/passwd",
            "\\server",
            "https://example.com/x",
            "file:/etc/passwd",
            "a\nb",
        ] {
            assert!(confine(&f.root, path).is_err(), "{path:?} was accepted");
        }
    }

    #[test]
    fn symlinks_out_are_rejected() {
        let f = fixture();
        symlink("../outside/secret", f.root.join("file-link")).unwrap();
        symlink(
            f.root.parent().unwrap().join("outside"),
            f.root.join("dir-link"),
        )
        .unwrap();
        // The name of a sibling starts with the name of the root.
        let sibling = f.root.with_file_name("install-other");
        fs::create_dir(&sibling).unwrap();
        symlink(&sibling, f.root.join("sibling-link")).unwrap();
        for path in ["file-link", "dir-link", "dir-link/secret", "sibling-link"] {
            let error = confine(&f.root, path).unwrap_err().to_string();
            assert!(error.contains("outside"), "{path}: {error}");
        }
    }

    #[test]
    fn symlinks_that_stay_inside_work() {
        let f = fixture();
        symlink("app/file", f.root.join("link")).unwrap();
        assert_eq!(confine(&f.root, "link").unwrap(), f.root.join("app/file"));
        // The root itself may be a link, as with `mise link`.
        let link = f.root.with_file_name("root-link");
        symlink(&f.root, &link).unwrap();
        assert_eq!(confine(&link, "app/file").unwrap(), f.root.join("app/file"));
    }

    #[test]
    fn trees_are_checked_file_by_file() {
        let f = fixture();
        fs::create_dir_all(f.root.join("icons/48x48/apps")).unwrap();
        fs::write(f.root.join("icons/48x48/apps/a.png"), "x").unwrap();
        symlink("a.png", f.root.join("icons/48x48/apps/b.png")).unwrap();
        let files = confine_tree(&f.root, "icons").unwrap();
        let names: Vec<_> = files.iter().map(|f| f.relative.to_str().unwrap()).collect();
        assert_eq!(names, ["48x48/apps/a.png", "48x48/apps/b.png"]);

        symlink("../../outside/secret", f.root.join("icons/evil.png")).unwrap();
        assert!(confine_tree(&f.root, "icons").is_err());
        fs::remove_file(f.root.join("icons/evil.png")).unwrap();

        symlink(".", f.root.join("icons/loop")).unwrap();
        assert!(confine_tree(&f.root, "icons").is_err());
    }
}
