//! Unpacks a `.deb` that mise saved as it is, because mise can't unpack this format.
//!
//! Only the package's files are used. Its scripts, which would change the system, never run.

use std::{
    fs::{self, File, Permissions},
    io::{self, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use tar::EntryType;

use crate::confine::confine;

/// The folder in the install dir that holds the package's files.
pub const FOLDER: &str = "deb";
/// Of unfinished work. An interrupted run leaves it, and the next one deletes it.
const TEMP_PREFIX: &str = ".reel-";

const AR_MAGIC: &[u8] = b"!<arch>\n";

/// Well above any desktop app. They stop an archive that would fill the disk.
#[derive(Clone, Copy)]
struct Limits {
    bytes: u64,
    files: usize,
}

const LIMITS: Limits = Limits {
    bytes: 8 * 1024 * 1024 * 1024,
    files: 200_000,
};

/// Unpacks `<install_dir>/<file>` into `<install_dir>/deb`, and then replaces the file with a link
/// to `program`, a path in the package. The link also marks the work as done, so this can run any
/// number of times.
pub fn unpack(install_dir: &Path, file: &str, program: &str) -> Result<()> {
    unpack_within(install_dir, file, program, LIMITS)
}

fn unpack_within(install_dir: &Path, file: &str, program: &str, limits: Limits) -> Result<()> {
    let saved = install_dir.join(file);
    let folder = install_dir.join(FOLDER);
    let metadata = saved
        .symlink_metadata()
        .with_context(|| format!("cannot find {}", saved.display()))?;
    if metadata.is_symlink() {
        return Ok(());
    }
    clean_up(install_dir)?;
    // It gets this name only once it is complete.
    if !folder.exists() {
        let temp = temp_dir(install_dir)?;
        extract(&saved, temp.path(), limits)
            .with_context(|| format!("cannot unpack {}", saved.display()))?;
        fs::set_permissions(temp.path(), Permissions::from_mode(0o755))?;
        fs::rename(temp.keep(), &folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
    }
    let target = confine(&folder, program)?;
    let mode = target.metadata()?.permissions().mode();
    ensure!(
        target.is_file() && mode & 0o111 != 0,
        "{program} in the package isn't a program"
    );
    // In a folder of its own, because a link can't be created over an existing file.
    let temp = temp_dir(install_dir)?;
    let link = temp.path().join("link");
    symlink(Path::new(FOLDER).join(program), &link)?;
    fs::rename(&link, &saved).with_context(|| format!("cannot replace {}", saved.display()))
}

fn temp_dir(install_dir: &Path) -> Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .tempdir_in(install_dir)
        .with_context(|| format!("cannot create a folder in {}", install_dir.display()))
}

fn clean_up(install_dir: &Path) -> Result<()> {
    for entry in fs::read_dir(install_dir)? {
        let entry = entry?;
        let ours = entry.file_name().to_string_lossy().starts_with(TEMP_PREFIX);
        if ours && entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())
                .with_context(|| format!("cannot delete {}", entry.path().display()))?;
        }
    }
    Ok(())
}

fn extract(deb: &Path, target: &Path, limits: Limits) -> Result<()> {
    let (name, data) = data_member(File::open(deb)?)?;
    let data = BufReader::with_capacity(1 << 20, data);
    match name.as_str() {
        "data.tar" => unpack_tar(data, target, limits),
        "data.tar.gz" => unpack_tar(flate2::bufread::GzDecoder::new(data), target, limits),
        "data.tar.xz" => unpack_tar(lzma_rust2::XzReader::new(data, true), target, limits),
        "data.tar.zst" => {
            let decoder = ruzstd::decoding::StreamingDecoder::new(data)
                .map_err(|error| anyhow::anyhow!("invalid zstd data: {error}"))?;
            unpack_tar(decoder, target, limits)
        }
        _ => bail!("{name} has a compression that reel doesn't know"),
    }
}

/// Finds `data.tar.*` in the `ar` archive that a `.deb` is.
fn data_member(mut deb: File) -> Result<(String, io::Take<File>)> {
    let mut magic = [0; AR_MAGIC.len()];
    ensure!(
        deb.read_exact(&mut magic).is_ok() && magic == AR_MAGIC,
        "it isn't a .deb package"
    );
    loop {
        // Name (16 bytes), time, owner, group and mode (32), size (10), end (2).
        let mut header = [0; 60];
        deb.read_exact(&mut header)
            .context("the package has no data.tar")?;
        ensure!(&header[58..] == b"`\n", "the package is damaged");
        let text = |range| std::str::from_utf8(&header[range]).map(str::trim_end);
        let name = text(0..16)?.trim_end_matches('/').to_owned();
        let size: u64 = text(48..58)?.parse().context("the package is damaged")?;
        if name.starts_with("data.tar") {
            return Ok((name, deb.take(size)));
        }
        // Members start at even positions.
        deb.seek(SeekFrom::Current(i64::try_from(size + size % 2)?))?;
    }
}

fn unpack_tar(data: impl Read, target: &Path, limits: Limits) -> Result<()> {
    let mut archive = tar::Archive::new(data);
    let (mut bytes, mut files) = (0_u64, 0);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let kind = entry.header().entry_type();
        files += 1;
        bytes = bytes.saturating_add(entry.size());
        ensure!(
            files <= limits.files && bytes <= limits.bytes,
            "the package is too large"
        );
        let shown = path.display();
        let depth = depth_of(&path).with_context(|| format!("{shown} leads outside"))?;
        match kind {
            EntryType::Regular | EntryType::Continuous | EntryType::Directory => {}
            EntryType::Symlink | EntryType::Link => {
                let link = entry.link_name()?.context("a link without a target")?;
                // A hard link's target is relative to the package, not to the link.
                let start = match kind {
                    EntryType::Symlink => depth.saturating_sub(1),
                    _ => 0,
                };
                ensure!(
                    stays_inside(&link, start),
                    "the link {shown} leads outside, to {}",
                    link.display()
                );
            }
            _ => bail!("{shown} is neither a file, a folder nor a link"),
        }
        // This also refuses to write through a link that leads out. It doesn't keep setuid bits.
        ensure!(entry.unpack_in(target)?, "{shown} leads outside");
    }
    ensure!(files > 0, "the package is empty");
    Ok(())
}

/// How many names the path has, or `None` if it isn't a plain relative one.
fn depth_of(path: &Path) -> Option<usize> {
    path.components().try_fold(0, |depth, part| match part {
        Component::Normal(_) => Some(depth + 1),
        Component::CurDir => Some(depth),
        _ => None,
    })
}

/// Whether a relative link in a folder `depth` levels down never rises above the top.
fn stays_inside(link: &Path, depth: usize) -> bool {
    link.components()
        .try_fold(depth, |depth, part| match part {
            Component::Normal(_) => Some(depth + 1),
            Component::CurDir => Some(depth),
            Component::ParentDir => depth.checked_sub(1),
            _ => None,
        })
        .is_some()
}

/// The unpacked package of an install, if it came as a `.deb`.
pub fn folder_of(install_dir: &Path) -> Option<PathBuf> {
    let folder = install_dir.join(FOLDER);
    folder.is_dir().then_some(folder)
}

#[cfg(test)]
pub mod testing {
    use std::io::Write;

    use super::*;

    pub fn header(path: &str, kind: EntryType, mode: u32, size: usize) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        // Not set_path(), which refuses the paths that some tests need.
        header.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
        header.set_entry_type(kind);
        header.set_mode(mode);
        header.set_size(size as u64);
        header.set_cksum();
        header
    }

    pub fn tar_of(entries: &[(&str, EntryType, u32, &str)]) -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        for (path, kind, mode, content) in entries {
            if matches!(kind, EntryType::Symlink | EntryType::Link) {
                let mut header = header(path, *kind, *mode, 0);
                header.as_old_mut().linkname[..content.len()].copy_from_slice(content.as_bytes());
                header.set_cksum();
                tar.append(&header, io::empty()).unwrap();
            } else {
                let header = header(path, *kind, *mode, content.len());
                tar.append(&header, content.as_bytes()).unwrap();
            }
        }
        tar.into_inner().unwrap()
    }

    pub fn gz(data: &[u8]) -> Vec<u8> {
        let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        out.write_all(data).unwrap();
        out.finish().unwrap()
    }

    pub fn ar(members: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = AR_MAGIC.to_vec();
        for (name, data) in members {
            let size = data.len();
            writeln!(
                out,
                "{name:<16}{:<12}{:<6}{:<6}{:<8}{size:<10}`",
                0, 0, 0, 100_644
            )
            .unwrap();
            out.extend_from_slice(data);
            out.extend(std::iter::repeat_n(b'\n', size % 2));
        }
        out
    }

    /// A package as Debian's tools write it, with data.tar.gz.
    pub fn deb(entries: &[(&str, EntryType, u32, &str)]) -> Vec<u8> {
        deb_with("data.tar.gz", &gz(&tar_of(entries)))
    }

    pub fn deb_with(name: &str, data: &[u8]) -> Vec<u8> {
        ar(&[
            ("debian-binary", b"2.0\n"),
            ("control.tar.xz", b"odd"),
            (name, data),
            ("_gpgorigin", b"signature"),
        ])
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use EntryType::{Directory, Link, Regular, Symlink};

    use super::{testing::*, *};

    const APP: &[(&str, EntryType, u32, &str)] = &[
        ("./", Directory, 0o755, ""),
        ("./usr/bin/", Directory, 0o755, ""),
        ("./usr/lib/app/", Directory, 0o755, ""),
        ("./usr/lib/app/app", Regular, 0o755, "program"),
        ("./usr/lib/app/sandbox", Regular, 0o4755, "setuid"),
        ("./usr/lib/app/data", Regular, 0o644, "data"),
        ("./usr/bin/app", Symlink, 0o777, "../lib/app/app"),
    ];

    fn install(deb: &[u8]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("app"), deb).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn mode(path: PathBuf) -> u32 {
        path.metadata().unwrap().permissions().mode() & 0o7777
    }

    fn check(dir: &Path) {
        assert_eq!(fs::read_to_string(dir.join("app")).unwrap(), "program");
        assert_eq!(
            fs::read_link(dir.join("app")).unwrap(),
            Path::new("deb/usr/bin/app")
        );
        assert_eq!(names(dir), ["app", "deb"]);
    }

    #[test]
    fn unpacks_and_links_the_program() {
        let dir = install(&deb(APP));
        assert_eq!(folder_of(dir.path()), None);
        unpack(dir.path(), "app", "usr/bin/app").unwrap();
        check(dir.path());
        let folder = folder_of(dir.path()).unwrap();
        assert_eq!(mode(folder.clone()), 0o755);
        assert_eq!(mode(folder.join("usr/lib/app/sandbox")), 0o755);
        assert_eq!(mode(folder.join("usr/lib/app/data")), 0o644);
        // Nothing to do the second time, so nothing changes.
        fs::write(folder.join("mark"), "").unwrap();
        unpack(dir.path(), "app", "usr/bin/app").unwrap();
        assert!(folder.join("mark").exists());
    }

    #[test]
    fn compressions() {
        let tar = tar_of(APP);
        let mut xz =
            lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
        xz.write_all(&tar).unwrap();
        let zst = ruzstd::encoding::compress_to_vec(
            tar.as_slice(),
            ruzstd::encoding::CompressionLevel::Fastest,
        );
        for (name, data) in [
            ("data.tar", tar),
            ("data.tar.xz", xz.finish().unwrap()),
            ("data.tar.zst", zst),
        ] {
            let dir = install(&deb_with(name, &data));
            unpack(dir.path(), "app", "usr/bin/app").unwrap();
            check(dir.path());
        }
        let dir = install(&deb_with("data.tar.lz4", b"x"));
        assert!(unpack(dir.path(), "app", "usr/bin/app").is_err());
    }

    #[test]
    fn an_interrupted_run_is_finished() {
        let dir = install(&deb(APP));
        // Interrupted while unpacking.
        fs::create_dir_all(dir.path().join(".reel-old/usr")).unwrap();
        unpack(dir.path(), "app", "usr/bin/app").unwrap();
        check(dir.path());
        // Interrupted before the link was made.
        fs::remove_file(dir.path().join("app")).unwrap();
        fs::write(dir.path().join("app"), "not read again").unwrap();
        unpack(dir.path(), "app", "usr/bin/app").unwrap();
        check(dir.path());
    }

    #[test]
    fn hostile_packages_leave_nothing_behind() {
        for entry in [
            ("../evil", Regular, 0o644, "x"),
            ("usr/../../evil", Regular, 0o644, "x"),
            ("/evil", Regular, 0o644, "x"),
            ("evil", Symlink, 0o777, "/etc/passwd"),
            ("evil", Symlink, 0o777, "../evil"),
            ("usr/evil", Symlink, 0o777, "../../evil"),
            ("usr/evil", Symlink, 0o777, "a/../../../evil"),
            ("evil", Link, 0o644, "/etc/passwd"),
            ("usr/evil", Link, 0o644, "../evil"),
            ("evil", EntryType::Fifo, 0o644, ""),
            ("evil", EntryType::Char, 0o644, ""),
            ("evil", EntryType::Block, 0o644, ""),
        ] {
            let dir = install(&deb(&[APP, &[entry]].concat()));
            assert!(
                unpack(dir.path(), "app", "usr/bin/app").is_err(),
                "{entry:?} was accepted"
            );
            assert_eq!(names(dir.path()), ["app"], "{entry:?}");
        }
    }

    #[test]
    fn damaged_packages() {
        let good = deb(APP);
        for bad in [
            &b""[..],
            b"<html>not found</html>",
            &good[..30],
            &good[..good.len() / 2],
            &ar(&[("debian-binary", b"2.0\n")]),
            &deb(&[]),
        ] {
            let dir = install(bad);
            assert!(unpack(dir.path(), "app", "usr/bin/app").is_err());
            assert_eq!(names(dir.path()), ["app"]);
        }
    }

    #[test]
    fn the_program_has_to_be_one() {
        for program in ["usr/bin/missing", "usr/lib/app", "usr/lib/app/data"] {
            let dir = install(&deb(APP));
            assert!(
                unpack(dir.path(), "app", program).is_err(),
                "{program} was accepted"
            );
            assert!(!dir.path().join("app").is_symlink());
        }
    }

    #[test]
    fn limits() {
        for (bytes, files) in [(10, 100), (1000, 3)] {
            let dir = install(&deb(APP));
            let limits = Limits { bytes, files };
            let error = unpack_within(dir.path(), "app", "usr/bin/app", limits).unwrap_err();
            assert!(format!("{error:#}").contains("too large"));
        }
    }
}
