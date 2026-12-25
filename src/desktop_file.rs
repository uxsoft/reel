//! Turns an app's `.desktop` file or template into the one reel installs.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs,
    ops::Range,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};

use crate::sidecar::{App, DesktopEntry};

const MAIN_GROUP: &str = "[Desktop Entry]";

/// Fills in the placeholders of `text`, makes the programs absolute and adds reel's own keys.
/// Everything else stays as it is.
pub fn render(app: &App, desktop: &DesktopEntry, text: &str) -> Result<String> {
    let renderer = Renderer {
        values: desktop.substitute.as_ref(),
        exec: desktop.exec.as_deref(),
        install_dir: &app.install_dir,
    };
    let mut lines: Vec<Cow<str>> = Vec::new();
    let mut groups = 0;
    let mut has_exec = false;
    // Where reel's keys go: after the last key of the main group.
    let mut end_of_main = 0;
    for line in text.lines() {
        // Readers ignore it, so an indented key counts too.
        let line = line.trim_ascii_start();
        if line.starts_with('[') {
            groups += 1;
            ensure!(
                groups > 1 || line.trim_end() == MAIN_GROUP,
                "the first group must be {MAIN_GROUP}"
            );
            lines.push(line.into());
        } else if line.starts_with('#') || line.trim().is_empty() {
            lines.push(line.into());
            continue;
        } else {
            ensure!(groups > 0, "{line:?} comes before {MAIN_GROUP}");
            let (key, value) = line
                .split_once('=')
                .with_context(|| format!("{line:?} isn't a key with a value"))?;
            let (key, value) = (key.trim_end(), value.trim_start());
            let new = match key {
                // reel installs no D-Bus service file, so such a launcher would do nothing.
                "DBusActivatable" => continue,
                _ if key.starts_with("X-Reel-") => continue,
                "Exec" => {
                    has_exec |= groups == 1;
                    Some(renderer.exec(value).with_context(|| line.to_owned())?)
                }
                "TryExec" => Some(renderer.try_exec(value).with_context(|| line.to_owned())?),
                _ => renderer.value(value)?,
            };
            lines.push(match new {
                Some(value) => format!("{key}={value}").into(),
                None => line.into(),
            });
        }
        if groups == 1 {
            end_of_main = lines.len();
        }
    }
    ensure!(groups > 0, "there is no {MAIN_GROUP} group");
    ensure!(has_exec, "{MAIN_GROUP} has no Exec");
    lines.splice(
        end_of_main..end_of_main,
        [
            format!("X-Reel-Managed={}", app.package).into(),
            format!("X-Reel-Version={}", escape(&app.version)).into(),
        ],
    );
    Ok(lines.join("\n") + "\n")
}

struct Renderer<'a> {
    /// `None` if the file isn't a template.
    values: Option<&'a BTreeMap<String, String>>,
    exec: Option<&'a Path>,
    install_dir: &'a Path,
}

impl Renderer<'_> {
    /// Replaces every `@KEY@`. `None` if there is nothing to replace.
    fn fill(&self, text: &str, encode: impl Fn(&str) -> String) -> Result<Option<String>> {
        let Some(values) = self.values else {
            return Ok(None);
        };
        let mut result = String::new();
        let mut rest = text;
        while let Some(range) = find_placeholder(rest) {
            let key = &rest[range.start + 1..range.end - 1];
            let value = values
                .get(key)
                .with_context(|| format!("the placeholder @{key}@ has no value in reel.toml"))?;
            result.push_str(&rest[..range.start]);
            result.push_str(&encode(value));
            rest = &rest[range.end..];
        }
        if rest.len() == text.len() {
            return Ok(None);
        }
        result.push_str(rest);
        Ok(Some(result))
    }

    /// The value of any key but `Exec` and `TryExec`.
    fn value(&self, value: &str) -> Result<Option<String>> {
        self.fill(value, escape)
    }

    fn try_exec(&self, value: &str) -> Result<String> {
        let program = unescape(value);
        let program = self.fill(&program, str::to_owned)?.unwrap_or(program);
        Ok(escape(&self.program(program.trim_end())?))
    }

    fn exec(&self, value: &str) -> Result<String> {
        let line = unescape(value);
        let words = split(&line)?;
        // `env NAME=value … program` keeps its start.
        let is_env = words
            .first()
            .is_some_and(|w| ["env", "/usr/bin/env", "/bin/env"].contains(&w.text.as_str()));
        let position = if is_env {
            1 + words[1..]
                .iter()
                .take_while(|w| w.text.contains('=') && !w.text.starts_with('-'))
                .count()
        } else {
            0
        };
        ensure!(position < words.len(), "it names no program");
        ensure!(
            !is_env || !words[position].text.starts_with('-'),
            "options of env aren't supported"
        );

        let mut result = String::new();
        let mut copied = 0;
        for (index, word) in words.iter().enumerate() {
            let new = if index == position {
                let program = word.text.replace("%%", "%");
                let program = self.fill(&program, str::to_owned)?.unwrap_or(program);
                self.check_name(&program)?;
                quote(&self.program(&program)?.replace('%', "%%"))
            } else if let Some(text) = self.fill(&word.text, |v| v.replace('%', "%%"))? {
                let quoted = quote(&text);
                ensure!(
                    quoted == text || !word.text.replace("%%", "").contains('%'),
                    "a field code can't be in the same argument as {text:?}, which needs quotes"
                );
                quoted
            } else {
                continue;
            };
            result.push_str(&line[copied..word.range.start]);
            result.push_str(&new);
            copied = word.range.end;
        }
        result.push_str(&line[copied..]);
        Ok(escape(&result))
    }

    /// The sidecar's `exec` replaces the path of a program, but not another program. That could be
    /// a wrapper like `sh -c` or `gamemoderun`, whose arguments make no sense for the app.
    fn check_name(&self, named: &str) -> Result<()> {
        if let Some(exec) = self.exec {
            ensure!(
                Path::new(named).file_name() == exec.file_name(),
                "it starts {named:?}, but linux.desktop.exec is {}. If that is right, the registry has to supply the .desktop file",
                exec.display()
            );
        }
        Ok(())
    }

    /// The absolute path of the program to start instead of `named`.
    fn program(&self, named: &str) -> Result<String> {
        let path = match self.exec {
            Some(exec) => exec.to_owned(),
            None => self.installed_program(named)?,
        };
        let metadata =
            fs::metadata(&path).with_context(|| format!("cannot find {}", path.display()))?;
        ensure!(
            metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
            "{} isn't a program",
            path.display()
        );
        let path = path.to_str().context("the path isn't valid UTF-8")?;
        Ok(path.to_owned())
    }

    fn installed_program(&self, named: &str) -> Result<PathBuf> {
        let path = Path::new(named);
        let inside = || -> Result<bool> {
            Ok(fs::canonicalize(path)?.starts_with(fs::canonicalize(self.install_dir)?))
        };
        if !path.is_absolute()
            || !inside().with_context(|| format!("cannot find {}", path.display()))?
        {
            bail!(
                "{named:?} isn't a path in the install folder. Set linux.desktop.exec in reel.toml"
            );
        }
        Ok(path.to_owned())
    }
}

/// `@KEY@`, with the key in the form that reel.toml allows.
fn find_placeholder(text: &str) -> Option<Range<usize>> {
    text.match_indices('@').find_map(|(start, _)| {
        let (key, _) = text[start + 1..].split_once('@')?;
        let valid = key.starts_with(|c: char| c.is_ascii_uppercase())
            && key
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        valid.then(|| start..start + key.len() + 2)
    })
}

/// Undoes the escapes that every string value can have. Unknown ones stay, as in `\$`, which
/// some files use in `Exec` although it should be `\\$`.
fn unescape(value: &str) -> String {
    let mut result = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            result.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => result.push(' '),
            Some('n') => result.push('\n'),
            Some('t') => result.push('\t'),
            Some('r') => result.push('\r'),
            Some('\\') => result.push('\\'),
            Some(other) => result.extend(['\\', other]),
            None => result.push('\\'),
        }
    }
    result
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
        .replace('\r', "\\r")
}

struct Word {
    range: Range<usize>,
    /// Without quotes.
    text: String,
}

/// Splits a command line like a shell does, which is also how GLib reads `Exec`.
fn split(line: &str) -> Result<Vec<Word>> {
    let mut words = Vec::new();
    let mut current: Option<Word> = None;
    let mut quote = None;
    let mut chars = line.char_indices();
    while let Some((start, c)) = chars.next() {
        if quote.is_none() && c.is_ascii_whitespace() {
            words.extend(current.take());
            continue;
        }
        let word = current.get_or_insert_with(|| Word {
            range: start..start,
            text: String::new(),
        });
        match (c, quote) {
            ('"' | '\'', None) => quote = Some(c),
            _ if quote == Some(c) => quote = None,
            ('\\', None | Some('"')) => {
                let (_, next) = chars.next().context("it ends with a backslash")?;
                if quote.is_some() && !"\"`$\\".contains(next) {
                    word.text.push('\\');
                }
                word.text.push(next);
            }
            _ => word.text.push(c),
        }
        word.range.end = chars.offset();
    }
    ensure!(quote.is_none(), "a quote isn't closed");
    words.extend(current);
    Ok(words)
}

/// Adds quotes if the argument needs them.
fn quote(argument: &str) -> String {
    let reserved = |c: char| c.is_ascii_whitespace() || "\"'\\><~|&;$*?#()`".contains(c);
    if !argument.is_empty() && !argument.contains(reserved) {
        return argument.to_owned();
    }
    let mut result = String::from("\"");
    for c in argument.chars() {
        if "\"`$\\".contains(c) {
            result.push('\\');
        }
        result.push(c);
    }
    result.push('"');
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{registry::Package, sidecar::LinuxFiles};

    struct Fixture {
        _temp: tempfile::TempDir,
        app: App,
    }

    /// An install dir called `name` with the programs `app` and `other`, and `data`.
    fn fixture(name: &str) -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let install_dir = temp.path().canonicalize().unwrap().join(name);
        fs::create_dir(&install_dir).unwrap();
        for (file, mode) in [("app", 0o755), ("other", 0o755), ("data", 0o644)] {
            let path = install_dir.join(file);
            fs::write(&path, "").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        }
        Fixture {
            _temp: temp,
            app: App {
                tool: "aqua:app".into(),
                package: Package::parse("o/app").unwrap(),
                version: "1.0".into(),
                install_dir,
                app_id: "app".into(),
                linux: LinuxFiles::default(),
                bundle: None,
            },
        }
    }

    impl Fixture {
        fn dir(&self) -> &str {
            self.app.install_dir.to_str().unwrap()
        }

        fn entry(&self, template: bool, exec: Option<&str>) -> DesktopEntry {
            let values = [("DIR", self.dir()), ("V", "1.0")];
            DesktopEntry {
                source: "/unused".into(),
                substitute: template.then(|| {
                    values
                        .map(|(k, v)| (k.into(), v.into()))
                        .into_iter()
                        .collect()
                }),
                exec: exec.map(|name| self.app.install_dir.join(name)),
            }
        }

        fn render(&self, template: bool, exec: Option<&str>, text: &str) -> Result<String> {
            render(&self.app, &self.entry(template, exec), text)
        }

        /// What becomes of one line in the main group, in a template.
        fn line(&self, exec: Option<&str>, line: &str) -> Result<String> {
            let text = format!("[Desktop Entry]\nExec=@DIR@/app\n{line}\n");
            let text = self.render(true, exec, &text)?;
            Ok(text.lines().nth(2).unwrap().to_owned())
        }
    }

    #[test]
    fn a_whole_file() {
        let f = fixture("install");
        let dir = f.dir();
        let source = "# Comment with @UNKNOWN@\n\n[Desktop Entry]\nName=App\nName[cs]=Aplikace\n\
            Exec=app %f\nTryExec=app\nX-Reel-Version=0\nDBusActivatable=true\nX-Mail=a@B@c\n\n\
            # The action\n[Desktop Action new]\nName=New\nExec=app  --new \"a b\"";
        let expected = format!(
            "# Comment with @UNKNOWN@\n\n[Desktop Entry]\nName=App\nName[cs]=Aplikace\n\
            Exec={dir}/app %f\nTryExec={dir}/app\nX-Mail=a@B@c\nX-Reel-Managed=o/app\n\
            X-Reel-Version=1.0\n\n\
            # The action\n[Desktop Action new]\nName=New\nExec={dir}/app  --new \"a b\"\n"
        );
        let result = f.render(false, Some("app"), source).unwrap();
        assert_eq!(result, expected);
        // reel's own output works as a source too, and Windows line ends are fine.
        assert_eq!(f.render(false, None, &result).unwrap(), expected);
        let windows = source.replace('\n', "\r\n");
        assert_eq!(f.render(false, Some("app"), &windows).unwrap(), expected);
    }

    #[test]
    fn programs() {
        let f = fixture("install");
        let dir = f.dir();
        let line = |exec, text: &str| f.line(exec, text).unwrap();
        assert_eq!(
            line(None, "Exec=@DIR@/other --v=@V@ %U"),
            format!("Exec={dir}/other --v=1.0 %U")
        );
        assert_eq!(
            line(None, "TryExec=@DIR@/other"),
            format!("TryExec={dir}/other")
        );
        assert_eq!(
            line(None, "Exec = \"@DIR@/other\""),
            format!("Exec={dir}/other")
        );
        assert_eq!(line(None, "Version=@V@"), "Version=1.0");
        // The sidecar's path wins, whatever the file says.
        for old in ["app", "/usr/bin/app", "@DIR@/x/app", "'my dir/app'"] {
            let new = line(Some("app"), &format!("Exec={old} -x \"\\\\$HOME\" %f"));
            assert_eq!(new, format!("Exec={dir}/app -x \"\\\\$HOME\" %f"));
        }
        assert_eq!(
            line(Some("app"), "Exec=env A=1 B=@V@ app %u"),
            format!("Exec=env A=1 B=1.0 {dir}/app %u")
        );
    }

    #[test]
    fn indented_lines() {
        let f = fixture("install");
        assert!(f.line(None, " Exec=/bin/sh -c x").is_err());
        assert!(f.line(None, "\tTryExec=/bin/sh").is_err());
        let source = "  # Comment\n [Desktop Entry]\n Exec=app\n\tDBusActivatable=true\n X-Reel-Version=0\n \n  [Desktop Action a]\n Exec=app -a";
        let dir = f.dir();
        assert_eq!(
            f.render(false, Some("app"), source).unwrap(),
            format!(
                "# Comment\n[Desktop Entry]\nExec={dir}/app\nX-Reel-Managed=o/app\nX-Reel-Version=1.0\n\n[Desktop Action a]\nExec={dir}/app -a\n"
            )
        );
    }

    #[test]
    fn unusual_install_folders() {
        let f = fixture("it's 100% $HOME \"x\" \\y");
        let parent = f.app.install_dir.parent().unwrap().display();
        let quoted = format!("\"{parent}/it's 100%% \\\\$HOME \\\\\"x\\\\\" \\\\\\\\y/app\"");
        let plain = format!("{}/app", f.dir());
        for exec in [None, Some("app")] {
            let line = f.line(exec, "Exec=@DIR@/app %f").unwrap();
            assert_eq!(line, format!("Exec={quoted} %f"));
            // Reading it back gives the real path.
            let words = split(&unescape(line.strip_prefix("Exec=").unwrap())).unwrap();
            assert_eq!(words[0].text.replace("%%", "%"), plain);
            assert_eq!(words[1].text, "%f");
        }
        let escaped = plain.replace('\\', "\\\\");
        assert_eq!(
            f.line(None, "TryExec=@DIR@/app").unwrap(),
            format!("TryExec={escaped}")
        );
        assert_eq!(
            f.line(None, "X-Path=@DIR@/app").unwrap(),
            format!("X-Path={escaped}")
        );
        assert!(f.line(None, "Exec=@DIR@/app --in=@DIR@/%f").is_err());
        // What reel wrote can be read again.
        let once = f
            .render(true, None, "[Desktop Entry]\nExec=@DIR@/app %f")
            .unwrap();
        assert_eq!(f.render(false, None, &once).unwrap(), once);
    }

    #[test]
    fn errors() {
        let f = fixture("install");
        for line in [
            "Exec=app",
            "Exec=/bin/sh",
            "Exec=@DIR@/missing",
            "Exec=@DIR@/data",
            "Exec=@DIR@/../install",
            "Exec=@DIR@",
            "Exec=",
            "Exec=\"@DIR@/app",
            "Exec=@DIR@/app \\\\",
            "Exec=env A=1",
            "Exec=env -i @DIR@/app",
            "Exec=env @DIR@/app @MISSING@",
            "TryExec=app",
            "Name=@MISSING@",
            "no value",
        ] {
            assert!(f.line(None, line).is_err(), "accepted: {line}");
        }
        // `exec` replaces no wrapper, and no other program.
        for line in [
            "Exec=sh -c \"app %U\"",
            "Exec=gamemoderun app %U",
            "Exec=env A=1 gamemoderun app",
            "Exec=other",
        ] {
            assert!(f.line(Some("app"), line).is_err(), "accepted: {line}");
        }
        assert!(f.line(Some("data"), "Name=x").is_err());
        for text in [
            "",
            "Name=x",
            "[Other]\nExec=app",
            "[Desktop Entry]\nName=x",
            "[Desktop Entry]\nName=x\n[Desktop Action a]\nExec=app",
        ] {
            assert!(
                f.render(false, Some("app"), text).is_err(),
                "accepted: {text}"
            );
        }
        // Without a template, @KEY@ is just text.
        f.render(false, Some("app"), "[Desktop Entry]\nExec=app @X@")
            .unwrap();
    }

    #[test]
    fn a_link_out_of_the_install_folder_is_no_program() {
        let f = fixture("install");
        std::os::unix::fs::symlink("/bin/sh", f.app.install_dir.join("sh")).unwrap();
        assert!(f.line(None, "Exec=@DIR@/sh").is_err());
    }
}
