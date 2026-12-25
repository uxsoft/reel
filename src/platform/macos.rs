//! App bundles in `~/Applications`.

use std::{
    ffi::OsString,
    fs::{self, File, FileType},
    io::{ErrorKind, Read},
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use plist::{Dictionary, Value};
use sha2::{Digest, Sha256};

use super::{
    Artifact, BundleInfo, Content, Platform, clean_up_folder, remove_folder, replace_folder,
    run_tool, touch,
};
use crate::{
    confine::confine,
    doctor::Check,
    fsutil,
    sidecar::{App, Os},
    state::Entry,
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
        remove_folder(path).map_err(explain_denial)
    }

    fn clean_up(&self, owned: &[Entry]) -> Vec<String> {
        clean_up_folder(&self.applications, owned, |path| self.inspect_bundle(path))
    }

    fn after_sync(&self, placed: &[PathBuf]) -> Vec<String> {
        if placed.is_empty() {
            return Vec::new();
        }
        let args = [Path::new("-f")]
            .into_iter()
            .chain(placed.iter().map(PathBuf::as_path));
        match run_tool(LSREGISTER, args) {
            Ok(true) => Vec::new(),
            Ok(false) => vec![format!(
                "{LSREGISTER} is missing, so macOS may take a while to notice the new apps"
            )],
            Err(error) => vec![format!("{error:#}")],
        }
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

/// `<CFBundleName>.app`, or the name the bundle already has if that can't be a file name. Without
/// `.app` at the end, macOS would show a folder, and reel wouldn't recognise it.
fn app_name(info: &Dictionary, source: &Path) -> Result<String> {
    let usable = |name: &str| {
        let name = name.strip_suffix(".app").unwrap_or(name);
        // Finder shows a `:` as a `/`.
        let valid = !name.is_empty()
            && !name.starts_with('.')
            && !name.contains(|c: char| c.is_control() || "/:".contains(c));
        valid.then(|| format!("{name}.app"))
    };
    text(info, "CFBundleName")
        .and_then(|name| usable(&name))
        // `source` is resolved, so it can be the target of a link and have any name.
        .or_else(|| usable(source.file_name()?.to_str()?))
        .context("neither CFBundleName nor the name of the folder can be used for the app")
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
/// everything would take long: girard brings its own Chromium. Without such a list there is no
/// other way.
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
    if sealed_files(&bundle.join("Contents"))?.is_none() {
        add_tree(bundle, Path::new(""), &mut all)?;
    }
    Ok(fsutil::hex(&all.finalize()))
}

/// Adds the path, the type and the content of everything in a folder. Links aren't followed.
fn add_tree(root: &Path, relative: &Path, all: &mut Sha256) -> Result<()> {
    for (name, kind) in entries(&root.join(relative))? {
        // Finder may add it at any time.
        if name == ".DS_Store" {
            continue;
        }
        let relative = relative.join(name);
        let path = root.join(&relative);
        let value = if kind.is_symlink() {
            let target = fs::read_link(&path)?;
            format!("link {}", fsutil::sha256(target.as_os_str().as_bytes()))
        } else if kind.is_dir() {
            "folder".to_owned()
        } else {
            let mode = path.symlink_metadata()?.permissions().mode();
            let digest = file_digest(&path)?.unwrap_or_default();
            format!("file {} {digest}", mode & 0o111 != 0)
        };
        let name = fsutil::sha256(relative.as_os_str().as_bytes());
        all.update(format!("{name} {value}\n"));
        if kind.is_dir() {
            add_tree(root, &relative, all)?;
        }
    }
    Ok(())
}

/// What is in a folder, sorted by name.
fn entries(dir: &Path) -> Result<Vec<(OsString, FileType)>> {
    let read = || -> std::io::Result<Vec<_>> {
        let mut entries = fs::read_dir(dir)?
            .map(|entry| entry.and_then(|e| Ok((e.file_name(), e.file_type()?))))
            .collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(entries)
    };
    read().with_context(|| format!("cannot read {}", dir.display()))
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

/// The signature's list of the files in `contents`. The older list `files` doesn't have links, so
/// it is no help.
fn sealed_files(contents: &Path) -> Result<Option<Dictionary>> {
    let seal = read_if_file(&contents.join("_CodeSignature/CodeResources"))?;
    Ok(seal
        .and_then(|bytes| dictionary(&bytes))
        .and_then(|mut seal| seal.remove("files2")?.into_dictionary()))
}

/// When a recipe renames a program, mise adds a link with the new name next to it. A signed
/// bundle may not contain added files, so with that link its signature is invalid. Links that
/// belong to the app are in the signature's list.
fn remove_unsealed_links(bundle: &Path) -> Result<()> {
    let bundle = fs::canonicalize(bundle)?;
    remove_links_in_code(&bundle, &bundle)
}

/// `code` is the app itself, or an app, a framework or the like inside it.
fn remove_links_in_code(app: &Path, code: &Path) -> Result<()> {
    let mut signed = vec![code.join("Contents"), code.to_owned()];
    // A framework has one signature per version. `Current` is a link to one of them.
    let versions = code.join("Versions");
    if versions.is_dir() {
        let folders = entries(&versions)?.into_iter().filter(|(_, k)| k.is_dir());
        signed.extend(folders.map(|(name, _)| versions.join(name)));
    }
    for contents in signed {
        let Some(sealed) = sealed_files(&contents)? else {
            continue;
        };
        let mut program = None;
        for info in ["Info.plist", "Resources/Info.plist"] {
            let info = read_if_file(&contents.join(info))?.and_then(|bytes| dictionary(&bytes));
            program = program.or(info.as_ref().and_then(executable).map(str::to_owned));
        }
        let unsealed = Unsealed {
            app,
            contents: &contents,
            sealed,
            program,
        };
        unsealed.remove_links(Path::new(""))?;
    }
    Ok(())
}

/// Finds the links that a signature doesn't know.
struct Unsealed<'a> {
    app: &'a Path,
    contents: &'a Path,
    sealed: Dictionary,
    /// The signature covers the main program, but its list doesn't name it.
    program: Option<String>,
}

impl Unsealed<'_> {
    fn remove_links(&self, relative: &Path) -> Result<()> {
        for (name, kind) in entries(&self.contents.join(relative))? {
            let relative = relative.join(&name);
            let path = self.contents.join(&relative);
            let is_sealed = relative
                .to_str()
                .is_none_or(|path| self.sealed.contains_key(path));
            if kind.is_dir() {
                if is_sealed {
                    // Code with its own signature, which covers what is in there.
                    remove_links_in_code(self.app, &path)?;
                } else {
                    self.remove_links(&relative)?;
                }
            } else if kind.is_symlink()
                && !is_sealed
                && !self.is_exempt(&relative)
                && self.leads_to_a_file(&path)
            {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    /// Files that belong to a signed bundle although the list leaves them out.
    fn is_exempt(&self, relative: &Path) -> bool {
        let is_program = self.program.as_ref().is_some_and(|program| {
            relative == Path::new("MacOS").join(program) || relative == Path::new(program)
        });
        let unlisted = ["Info.plist", "PkgInfo", "locversion.plist", ".DS_Store"];
        is_program || unlisted.iter().any(|name| relative.ends_with(name))
    }

    /// Like a link of mise, which leads to a program in the app.
    fn leads_to_a_file(&self, link: &Path) -> bool {
        fs::canonicalize(link).is_ok_and(|target| target.starts_with(self.app) && target.is_file())
    }
}

/// macOS lets a program change other apps only with the user's permission. Without it, the error
/// is EPERM. EACCES means that the folder's own permissions are in the way.
fn explain_denial(error: anyhow::Error) -> anyhow::Error {
    const EPERM: i32 = 1;
    let denied = error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.raw_os_error() == Some(EPERM))
    });
    if denied {
        error.context(
            "macOS denied access. If your terminal isn't allowed in System Settings > Privacy & Security > App Management, allow it there and run `reel desktop sync`",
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
        // The bundle in reel.toml is a link to a folder with another name.
        let f = Fixture::new(&info(&GOOD[1..]));
        let named = |name: &str| {
            let folder = f.app.with_file_name(name);
            fs::rename(&f.app, &folder).unwrap();
            let result = bundle(&folder).map(|(name, _)| name);
            fs::rename(&folder, &f.app).unwrap();
            result
        };
        assert_eq!(named("foo-1.2").unwrap(), "foo-1.2.app");
        assert!(named(".app").is_err() && named(".hidden").is_err());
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
        f.write(
            SEAL,
            &format!("{PLIST}<dict><key>files2</key><dict/></dict></plist>"),
        );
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
    fn without_a_seal_the_hash_covers_everything() {
        let f = Fixture::new(&info(&GOOD));
        let data = "Contents/Resources/deep/data";
        f.write(data, "one");
        let sealed = f.inspect().hash;
        f.write(data, "two");
        assert_eq!(f.inspect().hash, sealed, "the seal's list has the hash");

        fs::remove_file(f.app.join(SEAL)).unwrap();
        let mut hashes = vec![f.inspect().hash];
        f.write("Contents/Resources/.DS_Store", "Finder");
        assert_eq!(f.inspect().hash, hashes[0]);
        f.write(data, "six");
        hashes.push(f.inspect().hash);
        fs::set_permissions(f.app.join(data), fs::Permissions::from_mode(0o755)).unwrap();
        hashes.push(f.inspect().hash);
        fs::rename(
            f.app.join(data),
            f.app.join("Contents/Resources/deep/moved"),
        )
        .unwrap();
        hashes.push(f.inspect().hash);
        for target in ["moved", "nowhere"] {
            let link = f.app.join("Contents/Resources/deep/link");
            let _ = fs::remove_file(&link);
            symlink(target, link).unwrap();
            hashes.push(f.inspect().hash);
        }
        hashes.sort();
        hashes.dedup();
        assert_eq!(hashes.len(), 6);
    }

    #[test]
    fn links_deep_in_the_bundle() {
        let f = Fixture::new(&info(&GOOD));
        let seal = |keys: &[&str]| {
            let keys: String = keys
                .iter()
                .map(|key| format!("<key>{key}</key><dict/>"))
                .collect();
            format!("{PLIST}<dict><key>files2</key><dict>{keys}</dict></dict></plist>")
        };
        f.write(
            SEAL,
            &seal(&[
                "Resources/bin/tool",
                "Frameworks/F.framework",
                "Helpers/H.app",
            ]),
        );
        f.write("Contents/Resources/bin/tool", "");
        // Only the framework's own signature knows its links, and nothing lists the ones on top.
        let framework = "Contents/Frameworks/F.framework";
        f.write(&format!("{framework}/Versions/A/F"), "");
        f.write(&format!("{framework}/Versions/A/real"), "");
        f.write(
            &format!("{framework}/Versions/A/_CodeSignature/CodeResources"),
            &seal(&["real", "own"]),
        );
        let helper = "Contents/Helpers/H.app/Contents";
        f.write(&format!("{helper}/Info.plist"), &info(&GOOD));
        f.write(&format!("{helper}/MacOS/prog-bin"), "");
        f.write(
            &format!("{helper}/_CodeSignature/CodeResources"),
            &seal(&["MacOS/prog-bin"]),
        );
        let link = |target: &str, path: &str| {
            let path = f.app.join(path);
            symlink(target, &path).unwrap();
            path
        };
        let kept = [
            link("A", &format!("{framework}/Versions/Current")),
            link("Versions/Current/F", &format!("{framework}/F")),
            link("real", &format!("{framework}/Versions/A/own")),
            // The main program of the helper.
            link("prog-bin", &format!("{helper}/MacOS/prog")),
            // Not like anything mise adds.
            link("/etc", "Contents/Resources/outside"),
            link("bin", "Contents/Resources/folder"),
        ];
        let removed = [
            link("tool", "Contents/Resources/bin/mise-name"),
            link("bin/tool", "Contents/Resources/mise-name"),
            link("real", &format!("{framework}/Versions/A/mise-name")),
            link("prog-bin", &format!("{helper}/MacOS/mise-name")),
        ];
        remove_unsealed_links(&f.app).unwrap();
        for path in kept {
            assert!(path.is_symlink(), "{} is gone", path.display());
        }
        for path in removed {
            assert!(!path.is_symlink(), "{} is there", path.display());
        }
    }

    #[test]
    fn a_main_program_that_is_a_link_stays() {
        let f = Fixture::new(&info(&GOOD));
        let dir = f.app.join("Contents/MacOS");
        fs::rename(dir.join("prog"), dir.join("prog-bin")).unwrap();
        symlink("prog-bin", dir.join("prog")).unwrap();
        let before = f.inspect().hash;
        remove_unsealed_links(&f.app).unwrap();
        assert!(dir.join("prog").is_symlink());
        assert_eq!(f.inspect().hash, before);
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn a_missing_lsregister_is_reported() {
        let platform = Macos::new(Path::new("/h"));
        assert!(platform.after_sync(&[]).is_empty());
        let warnings = platform.after_sync(&["/h/Applications/X.app".into()]);
        assert!(warnings.len() == 1 && warnings[0].contains("is missing"));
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
        let explain = |code: i32| {
            let error = std::io::Error::from_raw_os_error(code);
            let error = anyhow::Error::from(error).context("cannot write");
            format!("{:#}", explain_denial(error))
        };
        // EPERM, EACCES and ENOENT.
        assert!(explain(1).contains("App Management"));
        assert!(!explain(13).contains("App Management"));
        assert!(!explain(2).contains("App Management"));
    }
}
