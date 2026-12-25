//! App bundles in `~/Applications`.

use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use plist::{Dictionary, Value};
use sha2::{Digest, Sha256};

use super::{Artifact, BundleInfo, Content, Platform, replace_folder, run_tool, touch};
use crate::{
    confine::confine,
    doctor::Check,
    fsutil,
    sidecar::{App, Os},
};

const DITTO: &str = "/usr/bin/ditto";
/// Not documented by Apple, but there is no other tool for this.
const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
const INFO: &str = "Contents/Info.plist";
/// Lists the hash of every file the signature covers, except the main program and Info.plist.
const SEAL: &str = "Contents/_CodeSignature/CodeResources";

pub struct Macos {
    applications: PathBuf,
}

impl Macos {
    pub fn new(home: &Path) -> Self {
        Self {
            applications: home.join("Applications"),
        }
    }
}

impl Platform for Macos {
    fn os(&self) -> Os {
        Os::Macos
    }

    fn managed_roots(&self) -> Vec<PathBuf> {
        vec![self.applications.clone()]
    }

    fn artifacts(&self, app: &App, _: &mut Vec<String>) -> Result<Vec<Artifact>> {
        let Some(source) = &app.bundle else {
            return Ok(Vec::new());
        };
        let (name, content) =
            bundle(source).with_context(|| format!("cannot use {}", source.display()))?;
        Ok(vec![Artifact::new(app, &self.applications, name, content)])
    }

    /// A bundle that can't be understood has no ID. The engine then leaves it alone.
    fn inspect_bundle(&self, path: &Path) -> Result<BundleInfo> {
        let info = read_if_file(&path.join(INFO))?
            .and_then(|bytes| dictionary(&bytes))
            .unwrap_or_default();
        Ok(BundleInfo {
            hash: hash(path, executable(&info))?,
            bundle_id: text(&info, "CFBundleIdentifier"),
            version: text(&info, "CFBundleShortVersionString"),
        })
    }

    fn place_bundle(&self, source: &Path, path: &Path, replace: bool) -> Result<()> {
        replace_folder(path, replace, |new| {
            // It keeps signatures, links and extended attributes, including a quarantine flag.
            let found = run_tool(DITTO, [source, new])?;
            ensure!(found, "{DITTO} is missing");
            remove_unsealed_links(new)?;
            touch(new)
        })
        .map_err(explain_denial)
    }

    fn remove_bundle(&self, path: &Path) -> Result<()> {
        // Deleting takes a while. An app that is only half there would have no ID any more, and
        // reel would never remove the rest.
        let parent = path.parent().context("path has no parent folder")?;
        let remove = || -> Result<()> {
            let temp = tempfile::Builder::new()
                .prefix(".reel-")
                .tempdir_in(parent)?;
            fs::rename(path, temp.path().join("old"))?;
            let kept = temp.path().to_owned();
            temp.close()
                .with_context(|| format!("cannot delete {}", kept.display()))
        };
        remove().map_err(explain_denial)
    }

    fn after_sync(&self, placed: &[PathBuf]) -> Vec<String> {
        if placed.is_empty() {
            return Vec::new();
        }
        let args = [Path::new("-f")]
            .into_iter()
            .chain(placed.iter().map(PathBuf::as_path));
        let result = run_tool(LSREGISTER, args);
        result
            .err()
            .map(|error| format!("{error:#}"))
            .into_iter()
            .collect()
    }

    fn doctor(&self) -> Vec<Check> {
        Vec::new()
    }
}

/// Checks an app that mise installed. Returns the file name it gets in `~/Applications`.
fn bundle(source: &Path) -> Result<(String, Content)> {
    let info = fs::read(confine(source, INFO)?)?;
    let info = dictionary(&info).context("Info.plist isn't a valid property list")?;
    // Without an ID, reel could never tell again that the app is its own.
    let bundle_id =
        text(&info, "CFBundleIdentifier").context("Info.plist has no CFBundleIdentifier")?;
    let executable =
        executable(&info).context("Info.plist has no CFBundleExecutable that is a file name")?;
    let program = confine(source, &format!("Contents/MacOS/{executable}"))?;
    ensure!(program.is_file(), "{} isn't a file", program.display());
    let content = Content::Bundle {
        source: source.to_owned(),
        hash: hash(source, Some(executable))?,
        bundle_id: Some(bundle_id),
        version: text(&info, "CFBundleShortVersionString"),
    };
    Ok((app_name(&info, source)?, content))
}

/// `<CFBundleName>.app`, or the name the bundle already has if that can't be a file name.
fn app_name(info: &Dictionary, source: &Path) -> Result<String> {
    let name = text(info, "CFBundleName").unwrap_or_default();
    let name = name.strip_suffix(".app").unwrap_or(&name);
    // Finder shows a `:` as a `/`.
    if !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(|c: char| c.is_control() || "/:".contains(c))
    {
        return Ok(format!("{name}.app"));
    }
    let name = source.file_name().and_then(|name| name.to_str());
    Ok(name
        .context("the name of the app isn't valid UTF-8")?
        .to_owned())
}

fn dictionary(bytes: &[u8]) -> Option<Dictionary> {
    plist::from_bytes::<Value>(bytes).ok()?.into_dictionary()
}

/// A value that isn't empty.
fn text(info: &Dictionary, key: &str) -> Option<String> {
    let value = info.get(key)?.as_string()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// The name of the main program, if it is a plain file name.
fn executable(info: &Dictionary) -> Option<&str> {
    let name = info.get("CFBundleExecutable")?.as_string()?;
    (!name.contains('/') && !matches!(name, "" | "." | "..")).then_some(name)
}

/// `None` if there is no such file.
fn open(path: &Path) -> Result<Option<File>> {
    let open = || match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => File::open(path).map(Some),
        Ok(_) => Ok(None),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(error) => Err(error),
    };
    open().with_context(|| format!("cannot read {}", path.display()))
}

fn read_if_file(path: &Path) -> Result<Option<Vec<u8>>> {
    let Some(mut file) = open(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(Some(bytes))
}

/// Covers Info.plist, the main program and the signature's list of all other files. Reading
/// everything would take long: girard brings its own Chromium.
fn hash(bundle: &Path, executable: Option<&str>) -> Result<String> {
    let mut all = Sha256::new();
    let program = executable.map(|name| format!("Contents/MacOS/{name}"));
    for (label, path) in [
        ("info", Some(INFO)),
        ("program", program.as_deref()),
        ("seal", Some(SEAL)),
    ] {
        let digest = match path {
            Some(path) => file_digest(&bundle.join(path))?,
            None => None,
        };
        all.update(format!("{label} {}\n", digest.as_deref().unwrap_or("none")));
    }
    Ok(fsutil::hex(&all.finalize()))
}

fn file_digest(path: &Path) -> Result<Option<String>> {
    let Some(mut file) = open(path)? else {
        return Ok(None);
    };
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let count = file
            .read(&mut buffer)
            .with_context(|| format!("cannot read {}", path.display()))?;
        if count == 0 {
            return Ok(Some(fsutil::hex(&digest.finalize())));
        }
        digest.update(&buffer[..count]);
    }
}

/// When a recipe renames the program, mise adds a link with the new name next to it. A signed
/// bundle may not contain added files, so with that link its signature is invalid. Links that
/// belong to the app are in the signature's list.
fn remove_unsealed_links(bundle: &Path) -> Result<()> {
    let Some(seal) = read_if_file(&bundle.join(SEAL))?.and_then(|bytes| dictionary(&bytes)) else {
        return Ok(());
    };
    let is_sealed = |name: &str| {
        ["files", "files2"].iter().any(|list| {
            seal.get(list)
                .and_then(Value::as_dictionary)
                .is_some_and(|files| files.contains_key(&format!("MacOS/{name}")))
        })
    };
    for entry in fs::read_dir(bundle.join("Contents/MacOS"))? {
        let entry = entry?;
        if entry.file_type()?.is_symlink() && !entry.file_name().to_str().is_some_and(is_sealed) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// macOS lets a program change other apps only with the user's permission.
fn explain_denial(error: anyhow::Error) -> anyhow::Error {
    let denied = error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == ErrorKind::PermissionDenied)
    });
    if denied {
        error.context(
            "macOS denied access. Allow your terminal in System Settings > Privacy & Security > App Management, then run `reel desktop sync`",
        )
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    const PLIST: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">";

    fn info(values: &[(&str, &str)]) -> String {
        let values: String = values
            .iter()
            .map(|(key, value)| format!("<key>{key}</key><string>{value}</string>"))
            .collect();
        format!("{PLIST}<dict>{values}</dict></plist>")
    }

    const GOOD: [(&str, &str); 4] = [
        ("CFBundleName", "Nice Name"),
        ("CFBundleIdentifier", "org.x"),
        ("CFBundleExecutable", "prog"),
        ("CFBundleShortVersionString", "1.2"),
    ];

    struct Fixture {
        _temp: tempfile::TempDir,
        app: PathBuf,
    }

    impl Fixture {
        /// `X.app` with this Info.plist, the program `prog` and a seal that lists `MacOS/own`.
        fn new(info: &str) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let app = temp.path().canonicalize().unwrap().join("X.app");
            let fixture = Self { _temp: temp, app };
            fixture.write(INFO, info);
            fixture.write("Contents/MacOS/prog", "program");
            fixture.write(
                SEAL,
                &format!(
                    "{PLIST}<dict><key>files2</key><dict><key>MacOS/own</key><dict><key>symlink</key><string>prog</string></dict></dict></dict></plist>"
                ),
            );
            fixture
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.app.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn inspect(&self) -> BundleInfo {
            Macos::new(Path::new("/h"))
                .inspect_bundle(&self.app)
                .unwrap()
        }
    }

    #[test]
    fn a_good_bundle() {
        let f = Fixture::new(&info(&GOOD));
        let (name, content) = bundle(&f.app).unwrap();
        assert_eq!(name, "Nice Name.app");
        // The copy has to be recognised by what was recorded for the source.
        let inspected = f.inspect();
        assert_eq!(
            content,
            Content::Bundle {
                source: f.app.clone(),
                hash: inspected.hash,
                bundle_id: inspected.bundle_id,
                version: inspected.version,
            }
        );
        assert_eq!(f.inspect().bundle_id.unwrap(), "org.x");
        assert_eq!(f.inspect().version.unwrap(), "1.2");
    }

    #[test]
    fn names() {
        let name = |name: &str| {
            let f = Fixture::new(&info(&[&[("CFBundleName", name)], &GOOD[1..]].concat()));
            bundle(&f.app).unwrap().0
        };
        assert_eq!(name("Ünï code"), "Ünï code.app");
        assert_eq!(name("Y.app"), "Y.app");
        for bad in ["", " ", ".hidden", "..", "../Y", "a/b", "a:b", "a\nb"] {
            assert_eq!(name(bad), "X.app", "{bad:?}");
        }
        assert_eq!(
            bundle(&Fixture::new(&info(&GOOD[1..])).app).unwrap().0,
            "X.app"
        );
    }

    #[test]
    fn unusable_bundles() {
        for text in [
            "not a plist".to_owned(),
            format!("{PLIST}<array/></plist>"),
            info(&[GOOD[0], GOOD[2]]),
            info(&[GOOD[1]]),
            info(&[GOOD[1], ("CFBundleExecutable", "missing")]),
            info(&[GOOD[1], ("CFBundleExecutable", "../MacOS/prog")]),
            info(&[GOOD[1], ("CFBundleExecutable", "..")]),
        ] {
            let f = Fixture::new(&text);
            assert!(bundle(&f.app).is_err(), "{text}");
            // On the disk, it is only an app that isn't reel's.
            f.inspect();
        }
        let f = Fixture::new("not a plist");
        assert_eq!(f.inspect().bundle_id, None);
        fs::remove_dir_all(f.app.join("Contents")).unwrap();
        assert_eq!(f.inspect().bundle_id, None);
        fs::write(f.app.join("Contents"), "").unwrap();
        assert_eq!(f.inspect().bundle_id, None);
    }

    #[test]
    fn links_out_of_the_bundle_are_rejected() {
        for path in [INFO, "Contents/MacOS/prog"] {
            let f = Fixture::new(&info(&GOOD));
            let outside = f.app.with_file_name("outside");
            fs::rename(f.app.join(path), &outside).unwrap();
            symlink(&outside, f.app.join(path)).unwrap();
            let error = format!("{:#}", bundle(&f.app).unwrap_err());
            assert!(error.contains("outside"), "{error}");
        }
    }

    #[test]
    fn the_hash_covers_all_three_files() {
        let f = Fixture::new(&info(&GOOD));
        let mut hashes = vec![f.inspect().hash];
        assert_eq!(f.inspect().hash, hashes[0]);
        f.write("Contents/MacOS/prog", "other");
        hashes.push(f.inspect().hash);
        f.write(SEAL, "other");
        hashes.push(f.inspect().hash);
        fs::remove_file(f.app.join(SEAL)).unwrap();
        hashes.push(f.inspect().hash);
        f.write(INFO, &info(&GOOD[1..]));
        hashes.push(f.inspect().hash);
        hashes.sort();
        hashes.dedup();
        assert_eq!(hashes.len(), 5);
    }

    #[test]
    fn only_links_outside_the_seal_are_removed() {
        let f = Fixture::new(&info(&GOOD));
        let dir = f.app.join("Contents/MacOS");
        let add = || {
            for name in ["own", "mise-name"] {
                let _ = fs::remove_file(dir.join(name));
                symlink("prog", dir.join(name)).unwrap();
            }
        };
        let names = || {
            let entries = fs::read_dir(&dir).unwrap();
            let mut names: Vec<_> = entries.map(|e| e.unwrap().file_name()).collect();
            names.sort();
            names
        };
        add();
        f.write("Contents/MacOS/added", "not a link");
        remove_unsealed_links(&f.app).unwrap();
        assert_eq!(names(), ["added", "own", "prog"]);

        // Without a signature, nothing can break.
        add();
        fs::remove_file(f.app.join(SEAL)).unwrap();
        remove_unsealed_links(&f.app).unwrap();
        assert_eq!(names(), ["added", "mise-name", "own", "prog"]);
    }

    #[test]
    fn removal() {
        let f = Fixture::new(&info(&GOOD));
        let parent = f.app.parent().unwrap().to_owned();
        Macos::new(&parent).remove_bundle(&f.app).unwrap();
        assert_eq!(fs::read_dir(parent).unwrap().count(), 0);
    }

    #[test]
    fn a_denial_is_explained() {
        let explain = |kind: ErrorKind| {
            let error = anyhow::Error::from(std::io::Error::from(kind)).context("cannot write");
            format!("{:#}", explain_denial(error))
        };
        assert!(explain(ErrorKind::PermissionDenied).contains("App Management"));
        assert!(!explain(ErrorKind::NotFound).contains("App Management"));
    }
}
