//! `reel doctor`

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::{
    deb,
    engine::{self, OnDisk},
    mise::{InstalledTool, Mise},
    paths::Paths,
    platform::Platform,
    registry::{Index, Registry, Source},
    setup::{CACHE_TTL, HOOKS, Present, is_reel_registry},
    state::{Entry, Store},
};

const APPARMOR_PROFILE: &str = "etc/apparmor.d/reel-apps";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub level: Level,
    pub message: String,
}

impl Check {
    pub fn ok(message: impl Into<String>) -> Self {
        Self::new(Level::Ok, message)
    }

    pub fn warning(message: impl Into<String>) -> Self {
        Self::new(Level::Warning, message)
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self::new(Level::Error, message)
    }

    fn new(level: Level, message: impl Into<String>) -> Self {
        Self {
            level,
            message: message.into(),
        }
    }

    fn print(&self) {
        let label = match self.level {
            Level::Ok => "ok     ",
            Level::Warning => "warning",
            Level::Error => "error  ",
        };
        println!("{label}  {}", self.message);
    }
}

/// Prints every check. `false` if one of them is an error.
pub fn run(paths: &Paths, store: &Store, registry: &Registry, platform: &dyn Platform) -> bool {
    let mise = Mise::find(&paths.home);
    let mut checks = Vec::new();
    match &mise {
        Ok(mise) => {
            checks.push(Check::ok("mise is installed"));
            checks.extend(config_checks(
                Present::in_files(&paths.mise_global_configs()),
                &mise.registries(),
                registry.source(),
            ));
            checks.extend(cache_check(mise.registry_cache_ttl()));
        }
        Err(error) => checks.push(Check::error(format!("{error:#}"))),
    }
    checks.push(path_check(
        &paths.home.join(".local/bin"),
        &std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .unwrap_or_default(),
    ));

    if let Ok(mise) = &mise {
        let names = registry
            .index()
            .and_then(|index| Ok((index, mise.configured()?)));
        checks.extend(registry.take_warnings().into_iter().map(Check::warning));
        match names {
            Ok((index, configured)) => checks.extend(duplicate_checks(&index, &configured)),
            Err(error) => checks.push(Check::error(format!("{error:#}"))),
        }
        match store
            .load()
            .and_then(|owned| Ok((owned, mise.installed()?)))
        {
            Ok((owned, tools)) => {
                checks.extend(entry_checks(&owned, &tools, |path| {
                    engine::inspect(platform, path)
                }));
                checks.extend(sandbox_check(&owned, &tools, Path::new("/")));
            }
            Err(error) => checks.push(Check::error(format!("{error:#}"))),
        }
    }
    checks.extend(platform.doctor());

    checks.iter().for_each(Check::print);
    checks.iter().all(|check| check.level != Level::Error)
}

/// `effective` holds the registries mise reports. They can differ from the files, for example
/// when `MISE_AQUA_REGISTRIES` is set.
fn config_checks(present: Result<Present>, effective: &[String], source: &Source) -> Vec<Check> {
    let present = match present {
        Ok(present) => present,
        Err(error) => return vec![Check::error(format!("{error:#}"))],
    };
    // With REEL_REGISTRY, that registry is the one mise should use.
    let is_ours = |url: &String| {
        is_reel_registry(url)
            || match source {
                Source::Remote(base) => url.trim_end_matches('/') == base,
                Source::Local(root) => {
                    let path = Path::new(url.strip_prefix("file://").unwrap_or(url));
                    path == root || path == root.join("registry.yaml")
                }
            }
    };
    let mut checks = vec![if effective.iter().any(is_ours) {
        Check::ok("mise uses reel-registry")
    } else if present.registry {
        Check::error(
            "reel-registry is in the global mise config, but mise doesn't use it. Check MISE_AQUA_REGISTRIES and `mise settings get aqua.registries`",
        )
    } else {
        Check::error("mise doesn't use reel-registry. Run `reel setup`")
    }];
    checks.extend(HOOKS.iter().zip(present.hooks).map(|(hook, present)| {
        if present {
            Check::ok(format!("the {hook} hook is set"))
        } else {
            Check::error(format!("the {hook} hook is missing. Run `reel setup`"))
        }
    }));
    checks
}

/// Warns if mise uses a downloaded registry for more than an hour. `None` is mise's default, a week.
fn cache_check(ttl: Result<Option<String>>) -> Option<Check> {
    const WHY: &str = "so newly approved versions, and withdrawals of bad ones, reach you late";
    let ttl = match ttl {
        Ok(Some(ttl)) => ttl,
        Ok(None) => {
            return Some(Check::warning(format!(
                "mise looks for registry changes only once a week, {WHY}. Run `reel setup`"
            )));
        }
        Err(error) => {
            return Some(Check::warning(format!(
                "cannot tell how often mise looks for registry changes: {error:#}"
            )));
        }
    };
    let bare = ttl.bytes().all(|byte| byte.is_ascii_digit());
    let unit = if bare { " seconds" } else { "" };
    match seconds(&ttl) {
        Some(0..=3600) => None,
        Some(_) => Some(Check::warning(format!(
            "mise looks for registry changes only every {ttl}{unit}, {WHY}. Set aqua.registry_cache_ttl to {CACHE_TTL:?}"
        ))),
        None => Some(Check::warning(format!(
            "aqua.registry_cache_ttl is {ttl:?}, which isn't a duration. Set it to {CACHE_TTL:?}"
        ))),
    }
}

/// Reads a duration the way mise does (`parse_duration` in its `duration.rs`): jiff's formats,
/// such as `90m`, `1h, 30m` and `P1W`, or a bare number of seconds. Rounds up.
fn seconds(duration: &str) -> Option<u64> {
    let Ok(span) = duration.parse::<jiff::Span>() else {
        return duration.parse().ok();
    };
    // Months and years need a date to start from. This is mise's.
    let duration = span.to_duration(jiff::civil::date(2025, 1, 1)).ok()?;
    let whole = u64::try_from(duration.as_secs()).ok()?;
    match duration.subsec_nanos() {
        0 => Some(whole),
        1.. => Some(whole + 1),
        _ => None,
    }
}

fn path_check(bin: &Path, path: &[PathBuf]) -> Check {
    if path.iter().any(|dir| dir == bin) {
        Check::ok(format!("{} is on PATH", bin.display()))
    } else {
        Check::warning(format!("{} isn't on PATH", bin.display()))
    }
}

fn duplicate_checks(index: &Index, configured: &[String]) -> Vec<Check> {
    let duplicates = index.duplicates(configured);
    if duplicates.is_empty() {
        return vec![Check::ok("no app is configured under two names")];
    }
    duplicates
        .into_iter()
        .map(|(package, names)| {
            Check::warning(format!(
                "{package} is configured as {}. mise installs it once per name, so keep only the short one",
                names.join(" and ")
            ))
        })
        .collect()
}

fn entry_checks(
    owned: &[Entry],
    tools: &[InstalledTool],
    inspect: impl Fn(&Path) -> Result<OnDisk>,
) -> Vec<Check> {
    let mut checks = Vec::new();
    for entry in owned {
        let path = entry.path.display();
        if !tools.iter().any(|tool| tool.name == entry.tool) {
            checks.push(Check::warning(format!(
                "{path} is left over from {}, which isn't installed any more. Run `reel desktop sync`, or delete it if you changed it",
                entry.tool
            )));
            continue;
        }
        match inspect(&entry.path) {
            Ok(OnDisk::Missing) => checks.push(Check::warning(format!(
                "{path} is missing. Run `reel desktop sync`"
            ))),
            Ok(OnDisk::Bundle(bundle)) => {
                // The versions of the bundles, because the release tag can differ from them.
                if !entry.wrote(&bundle.hash)
                    && engine::is_newer(bundle.version.as_deref(), entry.bundle_version.as_deref())
                {
                    checks.push(Check::warning(format!(
                        "{path} updated itself to {}, but mise has {}. reel-registry hasn't necessarily scanned that version",
                        bundle.version.unwrap_or_default(),
                        entry.version
                    )));
                }
            }
            Ok(_) => {}
            Err(error) => checks.push(Check::error(format!("{error:#}"))),
        }
    }
    if checks.is_empty() {
        checks.push(Check::ok(format!(
            "all {} desktop entries belong to installed apps",
            owned.len()
        )));
    }
    checks
}

/// Ubuntu lets only programs with an AppArmor profile use the sandbox that Chromium-based apps
/// need. A package's own profile doesn't cover the copy that reel unpacks.
fn sandbox_check(owned: &[Entry], tools: &[InstalledTool], root: &Path) -> Option<Check> {
    let restricted =
        std::fs::read_to_string(root.join("proc/sys/kernel/apparmor_restrict_unprivileged_userns"))
            .is_ok_and(|value| value.trim() == "1");
    if !restricted || root.join(APPARMOR_PROFILE).exists() {
        return None;
    }
    let apps: Vec<_> = tools
        .iter()
        .filter(|tool| owned.iter().any(|entry| entry.tool == tool.name))
        .filter(|tool| deb::folder_of(&tool.install_path).is_some())
        .map(|tool| tool.name.as_str())
        .collect();
    (!apps.is_empty()).then(|| {
        Check::warning(format!(
            "this system blocks the sandbox of {}, so they may not start. Add the AppArmor profile /{APPARMOR_PROFILE} once, see https://github.com/uxsoft/reel#ubuntu",
            apps.join(" and ")
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{platform::BundleInfo, registry::DEFAULT_URL, setup::REGISTRY_URL, state::Kind};

    fn levels(checks: &[Check]) -> Vec<Level> {
        checks.iter().map(|c| c.level).collect()
    }

    #[test]
    fn config() {
        use Level::{Error, Ok as Fine};
        let source = Source::Remote(DEFAULT_URL.into());
        let ours = [REGISTRY_URL.to_owned()];
        let all = Present {
            registry: true,
            cache_ttl: true,
            hooks: [true; 2],
        };
        let check =
            |present, effective: &[String]| levels(&config_checks(Ok(present), effective, &source));
        assert_eq!(check(all, &ours), [Fine, Fine, Fine]);
        // Set in the file, but overridden by the environment.
        assert_eq!(check(all, &[]), [Error, Fine, Fine]);
        assert_eq!(check(Present::default(), &[]), [Error, Error, Error]);

        let local = Source::Local("/r".into());
        let effective = ["file:///r".to_owned()];
        assert_eq!(config_checks(Ok(all), &effective, &local)[0].level, Fine);
    }

    #[test]
    fn cache_time() {
        let check = |ttl: &str| cache_check(Ok(Some(ttl.to_owned())));
        for ttl in ["1h", "60 minutes", "0s", "3600", "PT1H", "PT30M", "1hr"] {
            assert!(check(ttl).is_none(), "{ttl}");
        }
        for ttl in [
            "1h30m", "1h, 30m", "1 day", "1w", "2wks", "1mo", "P1W", "PT2H", "86400", "3601",
            "1h 1ms",
        ] {
            let check = check(ttl).unwrap();
            assert_eq!(check.level, Level::Warning, "{ttl}");
            assert!(
                check.message.contains(&format!("only every {ttl}")),
                "{ttl}"
            );
        }
        // mise can't read these either.
        for ttl in ["", "soon", "-1d", "-5"] {
            assert!(
                check(ttl).unwrap().message.contains("isn't a duration"),
                "{ttl}"
            );
        }
        assert!(
            cache_check(Ok(None))
                .unwrap()
                .message
                .contains("only once a week")
        );
        let failed = cache_check(Err(anyhow::anyhow!("no such luck"))).unwrap();
        assert!(failed.message.contains("no such luck"));
        assert!(!failed.message.contains("week"));
    }

    #[test]
    fn same_app_under_two_names() {
        let index = Index::parse(include_str!("../tests/fixtures/registry/registry.yaml")).unwrap();
        let names = ["aqua:disktree", "aqua:tobi/disktree", "aqua:girard"].map(String::from);
        let checks = duplicate_checks(&index, &names);
        assert_eq!(levels(&checks), [Level::Warning]);
        assert!(
            checks[0]
                .message
                .contains("aqua:disktree and aqua:tobi/disktree")
        );
        assert_eq!(levels(&duplicate_checks(&index, &names[1..])), [Level::Ok]);
    }

    #[test]
    fn sandbox() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let entry = Entry {
            path: "/a/x.desktop".into(),
            root: None,
            kind: Kind::File,
            hash: "h".into(),
            package: "o/x".into(),
            tool: "aqua:x".into(),
            version: "1.0".into(),
            bundle_id: None,
            bundle_version: None,
            pending: None,
        };
        let tool = InstalledTool {
            name: "aqua:x".into(),
            version: "1.0".into(),
            install_path: root.join("install"),
        };
        let check = || {
            sandbox_check(
                std::slice::from_ref(&entry),
                std::slice::from_ref(&tool),
                root,
            )
        };
        let setting = root.join("proc/sys/kernel/apparmor_restrict_unprivileged_userns");
        std::fs::create_dir_all(root.join("install/deb")).unwrap();
        std::fs::create_dir_all(setting.parent().unwrap()).unwrap();
        assert!(check().is_none());
        std::fs::write(&setting, "0\n").unwrap();
        assert!(check().is_none());
        std::fs::write(&setting, "1\n").unwrap();
        assert!(check().unwrap().message.contains("sandbox of aqua:x"));
        // Not an app that reel manages, and one that didn't come as a .deb.
        assert!(sandbox_check(&[], std::slice::from_ref(&tool), root).is_none());
        std::fs::remove_dir(root.join("install/deb")).unwrap();
        assert!(check().is_none());
        std::fs::create_dir(root.join("install/deb")).unwrap();
        std::fs::create_dir_all(root.join("etc/apparmor.d")).unwrap();
        std::fs::write(root.join(APPARMOR_PROFILE), "").unwrap();
        assert!(check().is_none());
    }

    #[test]
    fn entries() {
        let entry = Entry {
            path: "/a/X.app".into(),
            root: None,
            kind: Kind::Bundle,
            hash: "hash 5.0".into(),
            package: "o/x".into(),
            tool: "aqua:x".into(),
            version: "1.0".into(),
            bundle_id: Some("x".into()),
            bundle_version: Some("5.0".into()),
            pending: None,
        };
        let tool = InstalledTool {
            name: "aqua:x".into(),
            version: "1.0".into(),
            install_path: "/i".into(),
        };
        let bundle = |version: &str| {
            OnDisk::Bundle(BundleInfo {
                hash: format!("hash {version}"),
                bundle_id: Some("x".into()),
                version: Some(version.into()),
            })
        };
        let check = |tools: &[InstalledTool], disk: OnDisk| {
            let checks = entry_checks(std::slice::from_ref(&entry), tools, |_| Ok(disk.clone()));
            (checks[0].level, checks[0].message.clone())
        };
        let tools = [tool];
        // Its own version is above the release tag 1.0.
        assert_eq!(check(&tools, bundle("5.0")).0, Level::Ok);
        assert!(
            check(&tools, bundle("6.0"))
                .1
                .contains("updated itself to 6.0")
        );
        assert!(check(&tools, OnDisk::Missing).1.contains("missing"));
        assert!(check(&[], bundle("1.0")).1.contains("left over"));
    }
}
