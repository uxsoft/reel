//! Reading what mise has installed.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::version;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledTool {
    /// As mise reports it, for example `aqua:disktree`.
    pub name: String,
    pub version: String,
    pub install_path: PathBuf,
}

/// What `reel desktop sync` works with.
#[derive(Debug, Default)]
pub struct Inventory {
    pub tools: Vec<InstalledTool>,
    /// `true` in a `postinstall` hook. Another `mise use -g` running at the same time may have
    /// installed a tool that isn't in the config yet, so a missing tool isn't necessarily gone.
    pub incomplete: bool,
}

#[derive(Deserialize)]
struct Record {
    version: String,
    install_path: PathBuf,
    installed: bool,
    active: bool,
}

fn parse(json: &str) -> Result<BTreeMap<String, Vec<Record>>> {
    serde_json::from_str(json).context("cannot read the output of `mise ls`")
}

/// The active version of every installed tool. If several are active, the newest one.
pub fn parse_installed(json: &str) -> Result<Vec<InstalledTool>> {
    let tools = parse(json)?.into_iter().filter_map(|(name, records)| {
        records
            .into_iter()
            .filter(|r| r.installed && r.active)
            .reduce(|best, r| {
                if version::is_newer(&r.version, &best.version) {
                    r
                } else {
                    best
                }
            })
            .map(|r| InstalledTool {
                name,
                version: r.version,
                install_path: r.install_path,
            })
    });
    Ok(tools.collect())
}

#[derive(Deserialize)]
struct JustInstalled {
    name: String,
    version: String,
    install_path: PathBuf,
}

/// Adds the tools of `MISE_INSTALLED_TOOLS`, which mise sets for the `postinstall` hook.
///
/// `mise use -g` runs the hook before it writes the config, so `mise ls --global` doesn't list a
/// new tool yet, and still reports the old version of an existing one. In a project, this also
/// picks up a tool that only the project uses. The next sync corrects that.
pub fn add_just_installed(tools: &mut Vec<InstalledTool>, json: &str) -> Result<()> {
    let new: Vec<JustInstalled> =
        serde_json::from_str(json).context("cannot read MISE_INSTALLED_TOOLS")?;
    let mut newest = BTreeMap::<String, JustInstalled>::new();
    for tool in new.into_iter().filter(|t| t.install_path.is_dir()) {
        match newest.get(&tool.name) {
            Some(best) if !version::is_newer(&tool.version, &best.version) => {}
            _ => {
                newest.insert(tool.name.clone(), tool);
            }
        }
    }
    tools.retain(|tool| !newest.contains_key(&tool.name));
    tools.extend(newest.into_values().map(|tool| InstalledTool {
        name: tool.name,
        version: tool.version,
        install_path: tool.install_path,
    }));
    Ok(())
}

pub struct Mise {
    program: PathBuf,
    home: PathBuf,
}

impl Mise {
    pub fn find(home: &Path) -> Result<Self> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let program = std::env::split_paths(&path)
            .chain([
                home.join(".local/bin"),
                "/opt/homebrew/bin".into(),
                "/usr/local/bin".into(),
            ])
            .map(|dir| dir.join("mise"))
            .find(|file| file.is_file())
            .context("cannot find mise. Install it from https://mise.jdx.dev")?;
        Ok(Self {
            program,
            home: home.to_owned(),
        })
    }

    /// Runs in the home directory, so that a project config in the current directory has no say.
    fn run(&self, args: &[&str], stderr: Stdio) -> Result<Output> {
        Command::new(&self.program)
            .args(args)
            .current_dir(&self.home)
            .env("PWD", &self.home)
            .stdin(Stdio::null())
            .stderr(stderr)
            .output()
            .with_context(|| format!("cannot run `mise {}`", args.join(" ")))
    }

    /// What a successful run printed.
    fn output(&self, args: &[&str], stderr: Stdio) -> Result<String> {
        let what = format!("mise {}", args.join(" "));
        let output = self.run(args, stderr)?;
        if !output.status.success() {
            bail!("`{what}` failed ({})", output.status);
        }
        String::from_utf8(output.stdout).with_context(|| format!("`{what}` printed invalid UTF-8"))
    }

    pub fn installed(&self) -> Result<Vec<InstalledTool>> {
        parse_installed(&self.output(
            &["ls", "--global", "--installed", "--json"],
            Stdio::inherit(),
        )?)
    }

    /// Like [`Self::installed`], with the tools the current `postinstall` hook is about.
    pub fn inventory(&self) -> Result<Inventory> {
        let mut tools = self.installed()?;
        // mise sets it only for `postinstall`, to `[]` if there was nothing to install.
        let hook = std::env::var("MISE_INSTALLED_TOOLS").ok();
        let hook = hook.filter(|json| !json.is_empty());
        if let Some(json) = &hook {
            add_just_installed(&mut tools, json)?;
        }
        Ok(Inventory {
            tools,
            incomplete: hook.is_some(),
        })
    }

    /// The names of all tools in the global config, installed or not.
    pub fn configured(&self) -> Result<Vec<String>> {
        let json = self.output(&["ls", "--global", "--json"], Stdio::inherit())?;
        Ok(parse(&json)?.into_keys().collect())
    }

    /// The registries mise really uses. Empty if none are set, which mise reports as an error.
    pub fn registries(&self) -> Vec<String> {
        self.output(&["settings", "get", "aqua.registries"], Stdio::null())
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    /// How long mise uses a downloaded registry, such as `1h`. `None` if it isn't set.
    pub fn registry_cache_ttl(&self) -> Result<Option<String>> {
        const SETTING: &str = "aqua.registry_cache_ttl";
        let output = self.run(&["settings", "get", SETTING], Stdio::piped())?;
        parse_setting(
            SETTING,
            output.status.success(),
            &String::from_utf8_lossy(&output.stdout),
            &String::from_utf8_lossy(&output.stderr),
        )
    }
}

/// Reads the answer of `mise settings get`. mise reports a setting that isn't set as an error. It
/// says the same if it couldn't load a config file, and only warns about the file.
fn parse_setting(
    setting: &str,
    success: bool,
    stdout: &str,
    stderr: &str,
) -> Result<Option<String>> {
    if success {
        return Ok(Some(stdout.trim().to_owned()));
    }
    if stderr.contains(&format!("Setting [{setting}] is not set"))
        && !stderr.contains("Error loading settings file")
    {
        return Ok(None);
    }
    // mise ends every error with these two lines.
    let reason: Vec<_> = stderr
        .lines()
        .filter(|line| !line.contains(" Version: ") && !line.contains("Run with --verbose"))
        .collect();
    bail!(
        "`mise settings get {setting}` failed: {}",
        reason.join("\n").trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings() {
        let parse = |success, stdout, stderr| parse_setting("a.b", success, stdout, stderr);
        assert_eq!(parse(true, "1h\n", "").unwrap().unwrap(), "1h");
        let unset = "mise ERROR Setting [a.b] is not set\nmise ERROR Version: 1\n";
        assert_eq!(parse(false, "", unset).unwrap(), None);
        // What mise 2026.12.17 prints for a broken global config.
        let broken =
            format!("mise WARN  Error loading settings file ~/x: TOML parse error\n{unset}");
        for stderr in [
            &broken,
            "mise ERROR Config files in ~/x are not trusted.",
            "",
        ] {
            let error = parse(false, "", stderr).unwrap_err().to_string();
            let first = stderr.lines().next().unwrap_or_default();
            assert!(error.contains(first), "{error}");
            assert!(!error.contains("Version"), "{error}");
        }
    }

    #[test]
    fn inventory_keeps_the_newest_active_version() {
        let json = r#"{
          "aqua:disktree": [
            {"version": "0.9.0", "install_path": "/i/aqua-disktree/0.9.0", "installed": true, "active": true},
            {"version": "0.11.0", "requested_version": "latest", "install_path": "/i/aqua-disktree/0.11.0",
             "source": {"type": "mise.toml", "path": "/c"}, "installed": true, "active": true},
            {"version": "0.12.0", "install_path": "/i/aqua-disktree/0.12.0", "installed": true, "active": false}
          ],
          "aqua:girard": [
            {"version": "0.1.66", "install_path": "/i/aqua-girard/0.1.66", "installed": false, "active": false}
          ]
        }"#;
        assert_eq!(
            parse_installed(json).unwrap(),
            [InstalledTool {
                name: "aqua:disktree".into(),
                version: "0.11.0".into(),
                install_path: "/i/aqua-disktree/0.11.0".into(),
            }]
        );
        assert!(parse_installed("{}").unwrap().is_empty());
        assert!(parse_installed("").is_err());
    }

    #[test]
    fn tools_of_the_running_hook_are_added() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let tool = |name: &str, version: &str, path: &Path| InstalledTool {
            name: name.into(),
            version: version.into(),
            install_path: path.into(),
        };
        let old = Path::new("/old");
        let mut tools = vec![tool("aqua:a", "1.0", old), tool("aqua:b", "1.0", old)];
        add_just_installed(&mut tools, "[]").unwrap();
        assert_eq!(tools.len(), 2);

        let path = serde_json::to_string(dir).unwrap();
        let json = format!(
            r#"[{{"name": "aqua:b", "version": "0.9", "requested_version": "0.9", "install_path": {path}}},
                {{"name": "aqua:c", "version": "2.0", "install_path": {path}}},
                {{"name": "aqua:c", "version": "1.0", "install_path": {path}}},
                {{"name": "aqua:d", "version": "1.0", "install_path": "/missing"}}]"#
        );
        add_just_installed(&mut tools, &json).unwrap();
        // The version just installed counts, even if it is older.
        assert_eq!(
            tools,
            [
                tool("aqua:a", "1.0", old),
                tool("aqua:b", "0.9", dir),
                tool("aqua:c", "2.0", dir),
            ]
        );
        assert!(add_just_installed(&mut tools, "x").is_err());
    }
}
