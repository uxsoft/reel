//! Where things live. The defaults are `~/.cache`, `~/.local/state` and `~/.config` on macOS too.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
    /// `~/.cache/reel`
    pub cache: PathBuf,
    /// `~/.local/state/reel`
    pub state: PathBuf,
    /// `~/.local/share`
    pub data_home: PathBuf,
    /// `~/.config/mise`
    pub mise_config_dir: PathBuf,
    /// `MISE_GLOBAL_CONFIG_FILE`, which replaces every other global config file.
    pub mise_config_override: Option<PathBuf>,
}

impl Paths {
    pub fn from_env() -> Result<Self> {
        let home = std::env::home_dir().context("cannot find the home directory")?;
        Ok(Self::resolve(home, |name| std::env::var_os(name)))
    }

    /// Relative values are ignored, as the XDG specification asks for.
    pub fn resolve(home: PathBuf, var: impl Fn(&str) -> Option<OsString>) -> Self {
        let absolute = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let base = |name: &str, default: &str| absolute(name).unwrap_or_else(|| home.join(default));
        Self {
            cache: base("XDG_CACHE_HOME", ".cache").join("reel"),
            state: base("XDG_STATE_HOME", ".local/state").join("reel"),
            data_home: base("XDG_DATA_HOME", ".local/share"),
            mise_config_dir: absolute("MISE_CONFIG_DIR")
                .unwrap_or_else(|| base("XDG_CONFIG_HOME", ".config").join("mise")),
            mise_config_override: absolute("MISE_GLOBAL_CONFIG_FILE"),
            home,
        }
    }

    /// The file `reel setup` writes to.
    pub fn mise_main_config(&self) -> PathBuf {
        self.mise_config_override
            .clone()
            .unwrap_or_else(|| self.mise_config_dir.join("config.toml"))
    }

    /// Every global config file that exists.
    pub fn mise_global_configs(&self) -> Vec<PathBuf> {
        if let Some(file) = &self.mise_config_override {
            return existing([file.clone()]);
        }
        let dir = &self.mise_config_dir;
        let mut files = conf_d(&dir.join("conf.d"));
        files.extend(existing(
            [
                "config.toml",
                "mise.toml",
                "config.local.toml",
                "mise.local.toml",
                "config.override.toml",
            ]
            .map(|name| dir.join(name)),
        ));
        files
    }
}

fn existing(files: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    files.into_iter().filter(|f| f.is_file()).collect()
}

/// `conf.d/*.toml` and `conf.d/<folder>/mise.toml`, without hidden files.
fn conf_d(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        if path.is_dir() {
            files.extend(existing(
                ["mise.toml", "mise.local.toml"].map(|name| path.join(name)),
            ));
        } else if path.extension().is_some_and(|e| e == "toml") {
            files.push(path);
        }
    }
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_overrides() {
        let home = PathBuf::from("/home/me");
        let paths = Paths::resolve(home.clone(), |_| None);
        assert_eq!(paths.cache, home.join(".cache/reel"));
        assert_eq!(paths.state, home.join(".local/state/reel"));
        assert_eq!(
            paths.mise_main_config(),
            home.join(".config/mise/config.toml")
        );

        let paths = Paths::resolve(home.clone(), |name| match name {
            "XDG_CONFIG_HOME" => Some("/cfg".into()),
            "XDG_CACHE_HOME" => Some("relative".into()),
            _ => None,
        });
        assert_eq!(paths.mise_main_config(), Path::new("/cfg/mise/config.toml"));
        assert_eq!(paths.cache, home.join(".cache/reel"));

        let paths = Paths::resolve(home, |name| {
            (name == "MISE_GLOBAL_CONFIG_FILE").then(|| "/x/g.toml".into())
        });
        assert_eq!(paths.mise_main_config(), Path::new("/x/g.toml"));
    }
}
