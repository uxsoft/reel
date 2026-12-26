//! The command of a macOS app.
//!
//! Chromium-based apps look for their files from the path they were started with, so they fail
//! when started through a link. A script starts them by their real path.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

use crate::{confine::confine, fsutil};

/// Makes `<install_dir>/<file>` a script that starts `program`. mise leaves a link to the app
/// there, which can't be started. Does nothing if the script is already there.
pub fn write(install_dir: &Path, file: &str, program: &str) -> Result<()> {
    let target = confine(install_dir, program)?;
    ensure!(target.is_file(), "{} isn't a file", target.display());
    let script = script(&install_dir.join(program))?;

    let file = Path::new(file);
    let folder = match file.parent().and_then(Path::to_str) {
        None | Some("") => install_dir.to_owned(),
        Some(parent) => confine(install_dir, parent)?,
    };
    let path: PathBuf = folder.join(file.file_name().context("the command has no name")?);
    match path.symlink_metadata() {
        Ok(there) if there.is_file() && fs::read(&path)? == script.as_bytes() => return Ok(()),
        Ok(there) => ensure!(!there.is_dir(), "{} is a folder", path.display()),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error).context(format!("cannot read {}", path.display())),
    }
    fsutil::write_atomic(&path, script.as_bytes(), 0o755, true)
}

fn script(program: &Path) -> Result<String> {
    let program = program
        .to_str()
        .context("the install path isn't valid UTF-8")?;
    let quoted = program.replace('\'', r"'\''");
    Ok(format!(
        "#!/bin/sh\n# Written by reel. The app can't be started through a link.\nexec '{quoted}' \"$@\"\n"
    ))
}

#[cfg(test)]
mod tests {
    use std::{
        os::unix::fs::{PermissionsExt, symlink},
        process::Command,
    };

    use super::*;

    #[test]
    fn a_link_to_the_app_becomes_a_script() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap().join("it's 1.0");
        let program = "X.app/Contents/MacOS/X y";
        let real = dir.join(program);
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fsutil::write_atomic(&real, b"#!/bin/sh\necho \"$0|$1|$#\"\n", 0o755, false).unwrap();
        fs::create_dir(dir.join("bin")).unwrap();
        let file = dir.join("bin/x");
        symlink("../X.app", &file).unwrap();

        write(&dir, "bin/x", program).unwrap();
        let output = Command::new(&file).args(["a b", "c"]).output().unwrap();
        let expected = format!("{}|a b|2\n", real.display());
        assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
        // The app itself is as it was.
        assert_eq!(fs::read_dir(real.parent().unwrap()).unwrap().count(), 1);

        // Nothing is written the second time.
        let id = |path: &Path| fsutil::is_same(path, &dir.join("kept"));
        fs::hard_link(&file, dir.join("kept")).unwrap();
        write(&dir, "bin/x", program).unwrap();
        assert!(id(&file));
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o755);

        write(&dir, "x", program).unwrap();
        assert!(dir.join("x").is_file());
    }

    #[test]
    fn nothing_outside_is_touched() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let dir = base.join("install");
        fs::create_dir_all(dir.join("X.app")).unwrap();
        fs::create_dir(base.join("other")).unwrap();
        fs::write(base.join("secret"), "").unwrap();
        fs::write(dir.join("X.app/X"), "").unwrap();
        symlink("../other", dir.join("bin")).unwrap();
        symlink("../secret", dir.join("X.app/out")).unwrap();

        assert!(write(&dir, "bin/x", "X.app/X").is_err());
        assert!(write(&dir, "x", "X.app/out").is_err());
        assert!(write(&dir, "x", "X.app/missing").is_err());
        assert!(write(&dir, "X.app", "X.app/X").is_err());
        assert_eq!(fs::read_dir(base.join("other")).unwrap().count(), 0);
    }
}
