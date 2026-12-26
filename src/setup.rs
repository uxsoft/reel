//! `reel setup`: adds reel-registry and the hooks to the global mise config.

use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use toml_edit::{
    Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value, value,
};

use crate::{fsutil, paths::Paths};

pub const REGISTRY_URL: &str = "https://github.com/uxsoft/reel-registry";
/// How long mise may use a downloaded registry before it looks for a new one. Its default is a
/// week, and approved or yanked versions would reach users that late.
pub const CACHE_TTL: &str = "1h";
pub const HOOK_COMMAND: &str = "reel desktop sync";
pub const HOOKS: [&str; 2] = ["postinstall", "postuninstall"];

pub struct Outcome {
    pub file: PathBuf,
    pub added: Vec<String>,
}

impl Outcome {
    pub fn print(&self) {
        if self.added.is_empty() {
            println!("reel: mise is already set up for reel");
            return;
        }
        println!("reel: updated {}", self.file.display());
        for added in &self.added {
            println!("reel: added {added}");
        }
    }
}

/// Which settings a config file, or several of them together, already has.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Present {
    pub registry: bool,
    /// Any `aqua.registry_cache_ttl`: a value of the user's own is kept.
    pub cache_ttl: bool,
    /// In the order of [`HOOKS`].
    pub hooks: [bool; 2],
}

impl Present {
    pub fn in_files(files: &[PathBuf]) -> Result<Self> {
        let mut all = Self::default();
        for file in files {
            let text = fs::read_to_string(file)
                .with_context(|| format!("cannot read {}", file.display()))?;
            let one = Self::in_document(&parse(&text, file)?);
            all.registry |= one.registry;
            all.cache_ttl |= one.cache_ttl;
            for (all, one) in all.hooks.iter_mut().zip(one.hooks) {
                *all |= one;
            }
        }
        Ok(all)
    }

    fn in_document(doc: &DocumentMut) -> Self {
        let get = |path: &[&str]| {
            path.iter().try_fold(doc.as_item(), |item, key| {
                item.as_table_like().and_then(|table| table.get(key))
            })
        };
        Self {
            registry: get(&["settings", "aqua", "registries"])
                .and_then(Item::as_array)
                .is_some_and(|list| list.iter().filter_map(Value::as_str).any(is_reel_registry)),
            cache_ttl: get(&["settings", "aqua", "registry_cache_ttl"]).is_some(),
            hooks: HOOKS.map(|hook| get(&["hooks", hook]).is_some_and(runs_sync)),
        }
    }

    fn is_complete(self) -> bool {
        self.registry && self.cache_ttl && self.hooks == [true; 2]
    }
}

pub fn is_reel_registry(url: &str) -> bool {
    let url = url.trim().to_ascii_lowercase();
    let short = url.trim_end_matches('/').trim_end_matches(".git");
    short == REGISTRY_URL
        || url.starts_with("https://raw.githubusercontent.com/uxsoft/reel-registry/")
}

/// Whether a hook runs reel, in any of the forms mise accepts.
fn runs_sync(hook: &Item) -> bool {
    let command = |text: &str| text.contains(HOOK_COMMAND);
    let table = |table: &dyn TableLike| {
        table.get("run").is_some_and(|run| match run.as_array() {
            Some(list) => list.iter().filter_map(Value::as_str).any(command),
            None => run.as_str().is_some_and(command),
        })
    };
    match hook {
        Item::Value(Value::Array(list)) => list.iter().any(|value| match value {
            Value::InlineTable(inline) => table(inline),
            value => value.as_str().is_some_and(command),
        }),
        Item::ArrayOfTables(tables) => tables.iter().any(|t| table(t)),
        item => match item.as_table_like() {
            Some(like) => table(like),
            None => item.as_str().is_some_and(command),
        },
    }
}

fn parse(text: &str, file: &Path) -> Result<DocumentMut> {
    text.parse()
        .with_context(|| format!("{} isn't valid TOML", file.display()))
}

pub fn run(paths: &Paths) -> Result<Outcome> {
    let main = paths.mise_main_config();
    let mut outcome = Outcome {
        file: main.clone(),
        added: Vec::new(),
    };
    // A setting may live in conf.d or another global file. mise joins the registries of all
    // global files (tested with 2026.12.16), so a new list in the main file hides none of them.
    let present = Present::in_files(&paths.mise_global_configs())?;
    if present.is_complete() {
        return Ok(outcome);
    }

    // Dotfile managers link the config, so write to the file behind the link.
    let (file, text, mode) = match fs::canonicalize(&main) {
        Ok(file) => {
            let text = fs::read_to_string(&file)
                .with_context(|| format!("cannot read {}", file.display()))?;
            let mode = fs::metadata(&file)?.permissions().mode() & 0o7777;
            (file, text, mode)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            ensure!(
                !main.is_symlink(),
                "{} is a link to a file that doesn't exist",
                main.display()
            );
            (main.clone(), String::new(), 0o644)
        }
        Err(error) => return Err(error).context(format!("cannot read {}", main.display())),
    };
    let edited = edit(&text, present).with_context(|| format!("cannot edit {}", main.display()))?;
    fsutil::write_atomic(&file, edited.as_bytes(), mode, true)?;

    if !present.registry {
        outcome
            .added
            .push(format!("aqua.registries: {REGISTRY_URL}"));
    }
    if !present.cache_ttl {
        outcome
            .added
            .push(format!("aqua.registry_cache_ttl: {CACHE_TTL}"));
    }
    for (hook, present) in HOOKS.iter().zip(present.hooks) {
        if !present {
            outcome.added.push(format!("{hook} hook: {HOOK_COMMAND}"));
        }
    }
    Ok(outcome)
}

/// Adds what isn't `present` yet.
fn edit(text: &str, present: Present) -> Result<String> {
    let mut doc: DocumentMut = text.parse().context("invalid TOML")?;
    if !present.registry || !present.cache_ttl {
        let settings = child(doc.as_table_mut(), "settings", false)?;
        let aqua = child(settings, "aqua", true)?;
        if !present.registry {
            add_registry(aqua)?;
        }
        if !present.cache_ttl {
            aqua.insert("registry_cache_ttl", value(CACHE_TTL));
        }
    }
    for (hook, present) in HOOKS.iter().zip(present.hooks) {
        if !present {
            add_hook(child(doc.as_table_mut(), "hooks", false)?, hook)?;
        }
    }
    let result = doc.to_string();
    let check = result
        .parse()
        .map(|doc| Present::in_document(&doc))
        .context("the result would be invalid TOML")?;
    ensure!(
        check.registry >= !present.registry
            && check.cache_ttl >= !present.cache_ttl
            && (0..2).all(|i| check.hooks[i] >= !present.hooks[i]),
        "the settings couldn't be added. Add them by hand, see docs/DESIGN.md §3"
    );
    Ok(result)
}

/// The table at `key`, created if missing.
fn child<'a>(
    parent: &'a mut dyn TableLike,
    key: &str,
    dotted: bool,
) -> Result<&'a mut dyn TableLike> {
    if !parent.contains_key(key) {
        let mut table = Table::new();
        table.set_dotted(dotted);
        parent.insert(key, Item::Table(table));
    }
    parent
        .get_mut(key)
        .and_then(Item::as_table_like_mut)
        .with_context(|| format!("`{key}` isn't a table"))
}

fn add_registry(aqua: &mut dyn TableLike) -> Result<()> {
    match aqua.get_mut("registries") {
        None => {
            aqua.insert("registries", value(Array::from_iter([REGISTRY_URL])));
        }
        Some(item) => {
            let list = item
                .as_array_mut()
                .context("`aqua.registries` isn't a list")?;
            push(list, REGISTRY_URL.into());
        }
    }
    Ok(())
}

fn add_hook(hooks: &mut dyn TableLike, name: &str) -> Result<()> {
    let Some(item) = hooks.get_mut(name) else {
        hooks.insert(name, value(HOOK_COMMAND));
        return Ok(());
    };
    match item {
        Item::Value(Value::Array(list)) => push(list, HOOK_COMMAND.into()),
        Item::Value(old @ (Value::String(_) | Value::InlineTable(_))) => {
            // The list takes over the spacing and the comment behind the old value.
            let decor = old.decor().clone();
            let mut first = old.clone();
            first.decor_mut().clear();
            if let Value::InlineTable(table) = &mut first {
                table.set_dotted(false);
            }
            let mut list = Array::new();
            list.push_formatted(first);
            push(&mut list, HOOK_COMMAND.into());
            *list.decor_mut() = decor;
            *old = Value::Array(list);
        }
        Item::ArrayOfTables(tables) => tables.push(hook_table()),
        // [hooks.postinstall] becomes [[hooks.postinstall]], which keeps the comments in it.
        Item::Table(table) if !table.is_dotted() => {
            let mut tables = ArrayOfTables::new();
            tables.push(std::mem::take(table));
            tables.push(hook_table());
            *item = Item::ArrayOfTables(tables);
        }
        // `postinstall.run = "…"`
        Item::Table(table) => {
            let mut inline: InlineTable = std::mem::take(table).into_inline_table();
            inline.set_dotted(false);
            inline.fmt();
            let mut list = Array::new();
            list.push(inline);
            push(&mut list, HOOK_COMMAND.into());
            *item = value(list);
        }
        _ => bail!("`hooks.{name}` has a form reel doesn't know"),
    }
    Ok(())
}

fn hook_table() -> Table {
    let mut table = Table::new();
    table.insert("run", value(HOOK_COMMAND));
    table
}

/// Appends to a list. If the list has one item per line, the new one gets its own line too, and
/// comments stay behind the item they belong to.
fn push(list: &mut Array, new: Value) {
    let mut tail = String::new();
    let mut indent = String::from("  ");
    if let Some(last) = list.iter_mut().last() {
        let decor = last.decor_mut();
        if let Some(prefix) = decor.prefix().and_then(|p| p.as_str())
            && let Some((_, spaces)) = prefix.rsplit_once('\n')
        {
            indent = spaces.to_owned();
        }
        tail.push_str(decor.suffix().and_then(|s| s.as_str()).unwrap_or_default());
        decor.set_suffix("");
    }
    tail.push_str(list.trailing().as_str().unwrap_or_default());
    if !tail.contains('\n') {
        list.set_trailing("");
        list.push(new);
        return;
    }
    let closing = tail.rsplit_once('\n').map_or("", |(_, end)| end).to_owned();
    let new = new.decorated(format!("{}\n{indent}", tail.trim_end()), "");
    list.push_formatted(new);
    list.set_trailing(format!("\n{closing}"));
    list.set_trailing_comma(true);
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn complete(text: &str) -> bool {
        Present::in_document(&text.parse().unwrap()).is_complete()
    }

    /// Edits, and checks that a second look finds nothing to do and that no comment got lost.
    fn setup(text: &str) -> String {
        let present = Present::in_document(&text.parse().unwrap());
        let edited = edit(text, present).unwrap();
        assert!(complete(&edited), "{edited}");
        for comment in text.lines().filter_map(|l| l.split_once('#')) {
            assert!(edited.contains(comment.1), "lost #{}:\n{edited}", comment.1);
        }
        edited
    }

    #[test]
    fn empty_config() {
        assert_eq!(
            setup(""),
            r#"[settings]
aqua.registries = ["https://github.com/uxsoft/reel-registry"]
aqua.registry_cache_ttl = "1h"

[hooks]
postinstall = "reel desktop sync"
postuninstall = "reel desktop sync"
"#
        );
    }

    #[test]
    fn comments_and_order_survive() {
        let text = r#"# My tools
[tools]
node = "24" # LTS

# Settings
[settings]
experimental = true # yes
"#;
        assert_eq!(
            setup(text),
            r#"# My tools
[tools]
node = "24" # LTS

# Settings
[settings]
experimental = true # yes
aqua.registries = ["https://github.com/uxsoft/reel-registry"]
aqua.registry_cache_ttl = "1h"

[hooks]
postinstall = "reel desktop sync"
postuninstall = "reel desktop sync"
"#
        );
    }

    #[test]
    fn every_spelling_of_the_registries() {
        for text in [
            "settings.aqua.registries = ['file:///x'] # mine\n",
            "settings.experimental = true # x\n",
            "[settings]\naqua.registries = ['file:///x'] # mine\n",
            "[settings]\naqua = { registries = ['file:///x'] } # mine\n",
            "[settings]\naqua = { cosign = true } # mine\n",
            "[settings.aqua] # mine\nregistries = ['file:///x']\n",
            "[settings.aqua]\ncosign = true # mine\n",
            "settings = { aqua = { registries = ['file:///x'] } } # mine\n",
            "settings = { experimental = true } # mine\n",
            "[settings]\naqua.registries = [] # mine\n",
        ] {
            let edited = setup(text);
            assert_eq!(edited.contains("file:///x"), text.contains("file:///x"));
        }
    }

    #[test]
    fn an_existing_cache_time_is_kept() {
        for text in [
            "settings.aqua.registry_cache_ttl = '1d' # mine\n",
            "[settings]\naqua.registry_cache_ttl = '1d' # mine\n",
            "[settings]\naqua = { registry_cache_ttl = '1d' } # mine\n",
            "[settings.aqua] # mine\nregistry_cache_ttl = '1d'\n",
        ] {
            let edited = setup(text);
            assert!(edited.contains("registry_cache_ttl = '1d'"), "{edited}");
            assert_eq!(edited.matches("registry_cache_ttl").count(), 1, "{edited}");
        }
    }

    #[test]
    fn multi_line_lists() {
        let text = r#"[settings]
aqua.registries = [
    "file:///a", # first
    # about b
    "file:///b", # second
]
"#;
        let edited = setup(text);
        assert!(
            edited.starts_with(
                r#"[settings]
aqua.registries = [
    "file:///a", # first
    # about b
    "file:///b", # second
    "https://github.com/uxsoft/reel-registry",
]
"#
            ),
            "{edited}"
        );
        setup("[settings]\naqua.registries = [\n  'file:///a' # no comma\n]\n");
        setup("[settings]\naqua.registries = [\n  # nothing here\n]\n");
    }

    #[test]
    fn existing_hooks_are_kept() {
        for (text, expected) in [
            (
                "[hooks]\npostinstall = 'mine' # why\n",
                "postinstall = ['mine', \"reel desktop sync\"] # why\n",
            ),
            (
                "[hooks]\npostinstall = { run = 'mine' } # why\n",
                "postinstall = [{ run = 'mine' }, \"reel desktop sync\"] # why\n",
            ),
            (
                "[hooks]\npostinstall = ['mine'] # why\n",
                "postinstall = ['mine', \"reel desktop sync\"] # why\n",
            ),
            (
                "[hooks]\npostinstall.run = 'mine'\n",
                "postinstall = [{ run = 'mine' }, \"reel desktop sync\"]\n",
            ),
            (
                "[hooks.postinstall] # why\nrun = 'mine' # what\n",
                "[[hooks.postinstall]] # why\nrun = 'mine' # what\n\n[[hooks.postinstall]]\nrun = \"reel desktop sync\"\n",
            ),
            (
                "[[hooks.postinstall]] # why\nrun = 'mine'\n",
                "[[hooks.postinstall]] # why\nrun = 'mine'\n\n[[hooks.postinstall]]\nrun = \"reel desktop sync\"\n",
            ),
        ] {
            let edited = setup(text);
            assert!(edited.contains(expected), "{edited}");
        }
        assert!(edit("hooks = 1", Present::default()).is_err());
        assert!(edit("[hooks]\npostinstall = 1", Present::default()).is_err());
    }

    #[test]
    fn existing_settings_are_recognised() {
        for registry in [
            "https://github.com/uxsoft/reel-registry/",
            "https://github.com/uxsoft/reel-registry.git",
            "https://raw.githubusercontent.com/uxsoft/reel-registry/main/registry.yaml",
        ] {
            assert!(is_reel_registry(registry));
        }
        assert!(!is_reel_registry(
            "https://github.com/uxsoft/reel-registry-2"
        ));
        assert!(complete(
            "settings.aqua.registries = ['https://github.com/uxsoft/reel-registry']
settings.aqua.registry_cache_ttl = '1d'
[hooks]
postinstall = ['x', { run = 'reel desktop sync' }]
[[hooks.postuninstall]]
run = ['x', '~/bin/reel desktop sync']"
        ));
        // A comment doesn't count.
        assert!(!complete("# reel desktop sync"));
    }

    fn paths(home: &Path) -> Paths {
        Paths::resolve(home.to_owned(), |_| None)
    }

    #[test]
    fn running_twice_changes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        let config = paths.mise_main_config();
        assert_eq!(run(&paths).unwrap().added.len(), 4);
        assert_eq!(fs::read_to_string(&config).unwrap(), setup(""));

        let text = "# hi\n[tools] # tools\nnode   =   '24'\n[hooks]\npostinstall='x' # x\n";
        fs::write(&config, text).unwrap();
        run(&paths).unwrap();
        let first = fs::read(&config).unwrap();
        let modified = fs::metadata(&config).unwrap().modified().unwrap();
        assert!(run(&paths).unwrap().added.is_empty());
        assert_eq!(fs::read(&config).unwrap(), first);
        assert_eq!(fs::metadata(&config).unwrap().modified().unwrap(), modified);
    }

    #[test]
    fn links_and_permissions_are_kept() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        let config = paths.mise_main_config();
        let real = temp.path().join("dotfiles.toml");
        fs::write(&real, "# mine\n").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        symlink(&real, &config).unwrap();

        run(&paths).unwrap();
        assert!(config.is_symlink());
        let text = fs::read_to_string(&real).unwrap();
        assert!(text.contains("# mine") && complete(&text));
        assert_eq!(
            fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o600
        );

        fs::remove_file(&real).unwrap();
        assert!(run(&paths).is_err());
        assert!(config.is_symlink());
    }

    #[test]
    fn settings_in_other_global_files_count() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        let dir = paths.mise_config_dir.join("conf.d");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("reel.toml"),
            "[hooks]\npostinstall = 'reel desktop sync'\n",
        )
        .unwrap();
        assert_eq!(run(&paths).unwrap().added.len(), 3);
        let text = fs::read_to_string(paths.mise_main_config()).unwrap();
        assert!(!text.contains("postinstall ="), "{text}");
        assert!(run(&paths).unwrap().added.is_empty());
    }

    #[test]
    fn broken_configs_are_not_touched() {
        let temp = tempfile::tempdir().unwrap();
        let paths = paths(temp.path());
        let config = paths.mise_main_config();
        fsutil::write_atomic(&config, b"[tools", 0o644, true).unwrap();
        assert!(run(&paths).is_err());
        assert_eq!(fs::read(&config).unwrap(), b"[tools");
    }
}
