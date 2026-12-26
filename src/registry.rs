//! Access to reel-registry: its files, cached with their ETags, and the package names in it.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    io::Read,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{StatusCode, blocking::Client, header};
use serde::Deserialize;

use crate::{confine::check_relative, fsutil, mise::InstalledTool};

pub const DEFAULT_URL: &str = "https://raw.githubusercontent.com/uxsoft/reel-registry/main";
const TIMEOUT: Duration = Duration::from_secs(10);
/// Before each further try when the server is briefly unavailable. Only files without a cached copy
/// are tried again, and all together get only this many tries, so a longer outage doesn't hold up
/// mise's hook for long.
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];
const MAX_SIZE: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A base URL without a trailing slash.
    Remote(String),
    Local(PathBuf),
}

impl Source {
    /// `REEL_REGISTRY`, or the real registry.
    pub fn from_env(home: &Path) -> Result<Self> {
        match std::env::var("REEL_REGISTRY") {
            Ok(value) if !value.is_empty() => Self::parse(&value, home),
            Ok(_) | Err(std::env::VarError::NotPresent) => Ok(Self::Remote(DEFAULT_URL.into())),
            Err(error) => Err(anyhow!(error).context("cannot read REEL_REGISTRY")),
        }
    }

    pub fn parse(value: &str, home: &Path) -> Result<Self> {
        if value.starts_with("https://") || value.starts_with("http://") {
            return Ok(Self::Remote(value.trim_end_matches('/').to_owned()));
        }
        let path = value.strip_prefix("file://").unwrap_or(value);
        ensure!(
            !path.contains("://"),
            "REEL_REGISTRY must be an http(s) or file URL, or a path: {value}"
        );
        let path = match path.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => std::path::absolute(path)?,
        };
        Ok(Self::Local(path))
    }
}

/// `owner/repo`
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Package(String);

impl Package {
    /// The name becomes part of paths and URLs, so only safe characters are allowed.
    pub fn parse(name: &str) -> Result<Self> {
        let safe = |part: &str| {
            !part.is_empty()
                && !part.starts_with('.')
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        };
        match name.split_once('/') {
            Some((owner, repo)) if safe(owner) && safe(repo) => Ok(Self(name.to_owned())),
            _ => bail!("{name:?} isn't a valid owner/repo name"),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn folder(&self) -> String {
        format!("pkgs/{}", self.0)
    }
}

impl fmt::Display for Package {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub struct Registry {
    source: Source,
    cache: PathBuf,
    client: OnceCell<Client>,
    /// Set once the server can't be reached, so that being offline costs only one timeout.
    /// Errors of a single file don't count.
    offline: Cell<bool>,
    /// How many of [`RETRY_DELAYS`] are used up.
    retries: Cell<usize>,
    warnings: RefCell<Vec<String>>,
}

impl Registry {
    pub fn new(source: Source, cache_dir: &Path) -> Self {
        let key = match &source {
            Source::Remote(url) => &fsutil::sha256(url.as_bytes())[..16],
            Source::Local(_) => "local",
        };
        Self {
            cache: cache_dir.join("registry").join(key),
            source,
            client: OnceCell::new(),
            offline: Cell::new(false),
            retries: Cell::new(0),
            warnings: RefCell::default(),
        }
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    pub fn take_warnings(&self) -> Vec<String> {
        self.warnings.take()
    }

    fn warn(&self, warning: String) {
        let mut warnings = self.warnings.borrow_mut();
        if !warnings.contains(&warning) {
            warnings.push(warning);
        }
    }

    pub fn index(&self) -> Result<Index> {
        let file = self
            .file("registry.yaml")?
            .context("the registry has no registry.yaml")?;
        let yaml = fs::read_to_string(&file)?;
        let index = Index::parse(&yaml).context("cannot read the registry's registry.yaml")?;
        for skipped in &index.skipped {
            self.warn(format!("skipping a package of the registry: {skipped}"));
        }
        Ok(index)
    }

    /// The text of `reel.toml`, or `None` if the package has no sidecar.
    pub fn sidecar(&self, package: &Package) -> Result<Option<String>> {
        match self.file(&format!("{}/reel.toml", package.folder()))? {
            Some(file) => Ok(Some(fs::read_to_string(&file)?)),
            None => Ok(None),
        }
    }

    /// Makes a file in the package's folder available locally. Returns the folder to confine it
    /// to, which is the package's own.
    pub fn package_folder_with(&self, package: &Package, file: &str) -> Result<PathBuf> {
        check_relative(file)?;
        let folder = package.folder();
        self.file(&format!("{folder}/{file}"))?
            .with_context(|| format!("the registry has no {folder}/{file}"))?;
        Ok(match &self.source {
            Source::Remote(_) => self.cache.join("files").join(folder),
            Source::Local(root) => root.join(folder),
        })
    }

    /// The local path of a registry file, downloaded if necessary. `None` if it doesn't exist.
    fn file(&self, path: &str) -> Result<Option<PathBuf>> {
        check_relative(path)?;
        match &self.source {
            Source::Local(root) => {
                ensure!(
                    root.is_dir(),
                    "the registry folder {} doesn't exist",
                    root.display()
                );
                let file = root.join(path);
                Ok(file.is_file().then_some(file))
            }
            Source::Remote(url) => self.download(url, path),
        }
    }

    fn download(&self, base: &str, path: &str) -> Result<Option<PathBuf>> {
        let file = self.cache.join("files").join(path);
        let etag_file = self.cache.join("etags").join(path);
        let cached = file.is_file();
        let result = if self.offline.get() {
            Err(anyhow!("the registry can't be reached"))
        } else {
            let etag = cached
                .then(|| fs::read_to_string(&etag_file).ok())
                .flatten();
            self.request(&format!("{base}/{path}"), etag, !cached)
        };
        if let Err(error) = &result
            && is_unreachable(error)
        {
            self.offline.set(true);
        }
        match result {
            Ok(Response::NotModified) => Ok(Some(file)),
            Ok(Response::NotFound) => {
                // The ETag goes first: without it, the file is downloaded again.
                for stale in [&etag_file, &file] {
                    if stale.is_file() {
                        fs::remove_file(stale)?;
                    }
                }
                Ok(None)
            }
            Ok(Response::Body { bytes, etag }) => {
                // An old ETag with a new file only costs a download. The other way round, reel
                // would keep an outdated file.
                fsutil::write_atomic(&file, &bytes, 0o644, true)?;
                match etag {
                    Some(etag) => {
                        fsutil::write_atomic(&etag_file, etag.as_bytes(), 0o644, true)?;
                    }
                    None if etag_file.is_file() => fs::remove_file(&etag_file)?,
                    None => {}
                }
                Ok(Some(file))
            }
            Err(error) if cached => {
                // Being offline affects every file, so one warning is enough.
                self.warn(if self.offline.get() {
                    "the registry can't be reached, so cached files are used".to_owned()
                } else {
                    format!("using the cached {path}: {error:#}")
                });
                Ok(Some(file))
            }
            Err(error) => Err(error.context(format!("cannot download {path} from the registry"))),
        }
    }

    fn client(&self, base: &str) -> Result<&Client> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        let client = Client::builder()
            .user_agent(concat!("reel/", env!("CARGO_PKG_VERSION")))
            .timeout(TIMEOUT)
            .https_only(base.starts_with("https://"))
            .build()?;
        Ok(self.client.get_or_init(|| client))
    }

    fn request(&self, url: &str, etag: Option<String>, retry: bool) -> Result<Response> {
        let response = loop {
            let mut request = self.client(url)?.get(url);
            if let Some(etag) = &etag {
                request = request.header(header::IF_NONE_MATCH, etag);
            }
            let response = request.send()?;
            let Some(delay) = RETRY_DELAYS.get(self.retries.get()) else {
                break response;
            };
            if !retry || !is_temporary(response.status()) {
                break response;
            }
            self.retries.set(self.retries.get() + 1);
            thread::sleep(*delay);
        };
        match response.status() {
            StatusCode::NOT_MODIFIED => Ok(Response::NotModified),
            StatusCode::NOT_FOUND => Ok(Response::NotFound),
            StatusCode::OK => {
                let etag = response
                    .headers()
                    .get(header::ETAG)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                let mut bytes = Vec::new();
                response.take(MAX_SIZE + 1).read_to_end(&mut bytes)?;
                ensure!(bytes.len() as u64 <= MAX_SIZE, "{url} is too large");
                Ok(Response::Body { bytes, etag })
            }
            status => bail!("{url} answered {status}"),
        }
    }
}

/// Answers of an overloaded server. GitHub sends them now and then.
fn is_temporary(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

/// A connection error or a timeout, as opposed to a bad answer.
fn is_unreachable(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        if let Some(error) = cause.downcast_ref::<reqwest::Error>() {
            return error.is_connect() || error.is_timeout();
        }
        // Errors while reading the body arrive wrapped in an io::Error.
        cause.downcast_ref::<std::io::Error>().is_some_and(|error| {
            error.kind() == std::io::ErrorKind::TimedOut
                || error
                    .get_ref()
                    .and_then(|inner| inner.downcast_ref::<reqwest::Error>())
                    .is_some_and(|inner| inner.is_connect() || inner.is_timeout())
        })
    })
}

enum Response {
    NotModified,
    NotFound,
    Body {
        bytes: Vec<u8>,
        etag: Option<String>,
    },
}

#[derive(Deserialize)]
struct RawRegistry {
    #[serde(default)]
    packages: Vec<RawPackage>,
}

#[derive(Deserialize)]
struct RawPackage {
    name: Option<String>,
    repo_owner: Option<String>,
    repo_name: Option<String>,
    #[serde(default)]
    aliases: Vec<RawAlias>,
}

#[derive(Deserialize)]
struct RawAlias {
    name: String,
}

/// The names in the registry's `registry.yaml`: every `owner/repo` and every alias.
#[derive(Debug, Default)]
pub struct Index {
    names: BTreeMap<String, Package>,
    /// Why packages were left out. aqua allows names that reel has no use for, for example
    /// `owner/repo/tool`, and one of them must not stop the other apps.
    skipped: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTool {
    pub tool: InstalledTool,
    pub package: Package,
}

impl Index {
    pub fn parse(yaml: &str) -> Result<Self> {
        let raw: RawRegistry = serde_saphyr::from_str(yaml)?;
        let mut index = Self::default();
        for package in raw.packages {
            let name = match (package.name, package.repo_owner, package.repo_name) {
                (Some(name), _, _) => name,
                (None, Some(owner), Some(repo)) => format!("{owner}/{repo}"),
                _ => {
                    index
                        .skipped
                        .push("it has neither a name nor an owner and repo".into());
                    continue;
                }
            };
            let id = match Package::parse(&name) {
                Ok(id) => id,
                Err(error) => {
                    index.skipped.push(error.to_string());
                    continue;
                }
            };
            index.add(name, &id)?;
            for alias in package.aliases {
                index.add(alias.name, &id)?;
            }
        }
        Ok(index)
    }

    fn add(&mut self, name: String, package: &Package) -> Result<()> {
        if let Some(other) = self.names.get(&name)
            && other != package
        {
            bail!("the name {name:?} belongs to both {other} and {package}");
        }
        self.names.insert(name, package.clone());
        Ok(())
    }

    /// The package behind a mise tool name such as `aqua:disktree`.
    pub fn package(&self, tool: &str) -> Option<&Package> {
        self.names.get(tool.strip_prefix("aqua:")?)
    }

    /// Drops the tools the registry doesn't list. A package installed under both its short and
    /// its long name appears once, as the short one.
    pub fn resolve(&self, tools: &[InstalledTool]) -> Vec<ResolvedTool> {
        let mut resolved = BTreeMap::<&Package, &InstalledTool>::new();
        for tool in tools {
            let Some(package) = self.package(&tool.name) else {
                continue;
            };
            let rank = |tool: &InstalledTool| (is_long(&tool.name, package), tool.name.clone());
            resolved
                .entry(package)
                .and_modify(|best| {
                    if rank(tool) < rank(best) {
                        *best = tool;
                    }
                })
                .or_insert(tool);
        }
        resolved
            .into_iter()
            .map(|(package, tool)| ResolvedTool {
                tool: tool.clone(),
                package: package.clone(),
            })
            .collect()
    }

    /// Packages that appear under more than one name, with those names.
    pub fn duplicates(&self, tools: &[String]) -> Vec<(Package, Vec<String>)> {
        let mut names = BTreeMap::<&Package, BTreeSet<&String>>::new();
        for tool in tools {
            if let Some(package) = self.package(tool) {
                names.entry(package).or_default().insert(tool);
            }
        }
        names
            .into_iter()
            .filter(|(_, names)| names.len() > 1)
            .map(|(package, names)| (package.clone(), names.into_iter().cloned().collect()))
            .collect()
    }
}

fn is_long(tool: &str, package: &Package) -> bool {
    tool.strip_prefix("aqua:") == Some(package.as_str())
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::{Arc, Mutex},
        thread,
    };

    use super::*;

    const REGISTRY: &str = include_str!("../tests/fixtures/registry/registry.yaml");

    fn tool(name: &str) -> InstalledTool {
        InstalledTool {
            name: name.into(),
            version: "1.0.0".into(),
            install_path: "/i".into(),
        }
    }

    /// `(tool name, package)` of everything that resolves.
    fn resolve(names: &[&str]) -> Vec<(String, String)> {
        let tools: Vec<_> = names.iter().map(|name| tool(name)).collect();
        Index::parse(REGISTRY)
            .unwrap()
            .resolve(&tools)
            .into_iter()
            .map(|r| (r.tool.name, r.package.to_string()))
            .collect()
    }

    fn pair(tool: &str, package: &str) -> (String, String) {
        (tool.into(), package.into())
    }

    #[test]
    fn short_name() {
        assert_eq!(
            resolve(&["aqua:disktree", "aqua:girard"]),
            [
                pair("aqua:disktree", "tobi/disktree"),
                pair("aqua:girard", "uxsoft/girard-rs"),
            ]
        );
    }

    #[test]
    fn long_name() {
        assert_eq!(
            resolve(&["aqua:tobi/disktree"]),
            [pair("aqua:tobi/disktree", "tobi/disktree")]
        );
    }

    #[test]
    fn unknown_names_are_ignored() {
        // Other backends don't count, even with a name the registry has.
        assert!(
            resolve(&[
                "aqua:BurntSushi/ripgrep",
                "aqua:other/disktree",
                "disktree",
                "github:tobi/disktree",
                "node",
            ])
            .is_empty()
        );
    }

    #[test]
    fn both_forms_give_the_short_one() {
        let expected = [pair("aqua:disktree", "tobi/disktree")];
        assert_eq!(resolve(&["aqua:disktree", "aqua:tobi/disktree"]), expected);
        assert_eq!(resolve(&["aqua:tobi/disktree", "aqua:disktree"]), expected);

        let index = Index::parse(REGISTRY).unwrap();
        let configured = ["aqua:disktree", "aqua:girard", "aqua:tobi/disktree"].map(String::from);
        assert_eq!(
            index.duplicates(&configured),
            [(
                Package::parse("tobi/disktree").unwrap(),
                vec!["aqua:disktree".into(), "aqua:tobi/disktree".into()]
            )]
        );
        assert!(index.duplicates(&configured[..2]).is_empty());
    }

    #[test]
    fn bad_registries_are_rejected() {
        let ambiguous = "packages:
  - {repo_owner: a, repo_name: x, aliases: [{name: app}]}
  - {repo_owner: b, repo_name: x, aliases: [{name: app}]}";
        assert!(Index::parse(ambiguous).is_err());
    }

    #[test]
    fn unusable_packages_are_skipped() {
        for (owner, repo) in [
            ("..", "x"),
            ("a", ".."),
            ("a/b", "c"),
            ("a", "x?y"),
            ("", "x"),
        ] {
            let yaml = format!(
                "packages:
  - {{repo_owner: '{owner}', repo_name: '{repo}', aliases: [{{name: bad}}]}}
  - {{repo_owner: o, repo_name: r, name: o/r/gui}}
  - {{type: http}}
  - {{repo_owner: o, repo_name: good, aliases: [{{name: good}}]}}"
            );
            let index = Index::parse(&yaml).unwrap();
            assert_eq!(index.skipped.len(), 3);
            let names: Vec<_> = index.names.keys().collect();
            assert_eq!(names, ["good", "o/good"], "{owner}/{repo}");
        }
    }

    #[test]
    fn sources() {
        let home = Path::new("/home/me");
        let parse = |value| Source::parse(value, home).unwrap();
        assert_eq!(
            parse("https://example.com/r/"),
            Source::Remote("https://example.com/r".into())
        );
        assert_eq!(parse("file:///srv/r"), Source::Local("/srv/r".into()));
        assert_eq!(parse("/srv/r"), Source::Local("/srv/r".into()));
        assert_eq!(parse("~/r"), Source::Local("/home/me/r".into()));
        assert!(Source::parse("ftp://example.com", home).is_err());
    }

    /// Serves one body at every path but `/missing`, and logs `path status`.
    struct Server {
        url: String,
        body: Arc<Mutex<&'static str>>,
        log: Arc<Mutex<Vec<String>>>,
    }

    fn serve(body: &'static str) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let body = Arc::new(Mutex::new(body));
        let log = Arc::new(Mutex::new(Vec::new()));
        let (thread_body, thread_log) = (body.clone(), log.clone());
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let head: Vec<String> = BufReader::new(&stream)
                    .lines()
                    .map(|line| line.unwrap())
                    .take_while(|line| !line.is_empty())
                    .collect();
                let path = head[0].split(' ').nth(1).unwrap().to_owned();
                let sent = head.iter().find_map(|line| {
                    let (name, value) = line.split_once(": ")?;
                    name.eq_ignore_ascii_case("if-none-match")
                        .then(|| value.to_owned())
                });
                let body = *thread_body.lock().unwrap();
                let etag = format!("\"{}\"", fsutil::sha256(body.as_bytes()));
                let (status, body) = if body == "error" {
                    ("500 Oops", "")
                } else if body == "busy" {
                    // Only once.
                    *thread_body.lock().unwrap() = "back";
                    ("503 Busy", "")
                } else if path == "/missing" {
                    ("404 Not Found", "")
                } else if sent.as_ref() == Some(&etag) {
                    ("304 Not Modified", "")
                } else {
                    ("200 OK", body)
                };
                thread_log
                    .lock()
                    .unwrap()
                    .push(format!("{path} {}", &status[..3]));
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        Server { url, body, log }
    }

    #[test]
    fn etag_cache() {
        let temp = tempfile::tempdir().unwrap();
        let server = serve("one");
        let open = || Registry::new(Source::Remote(server.url.clone()), temp.path());
        let read = |registry: &Registry, path| {
            registry
                .file(path)
                .unwrap()
                .map(|file| fs::read_to_string(file).unwrap())
        };
        assert_eq!(read(&open(), "a/b").unwrap(), "one");
        assert_eq!(read(&open(), "a/b").unwrap(), "one");
        *server.body.lock().unwrap() = "two";
        assert_eq!(read(&open(), "a/b").unwrap(), "two");
        assert_eq!(read(&open(), "missing"), None);

        // A server error falls back to the cache. The other files are still requested.
        *server.body.lock().unwrap() = "error";
        let registry = open();
        assert_eq!(read(&registry, "a/b").unwrap(), "two");
        assert_eq!(read(&registry, "a/b").unwrap(), "two");
        assert!(registry.file("not-cached").is_err());
        *server.body.lock().unwrap() = "three";
        assert_eq!(read(&registry, "other").unwrap(), "three");
        assert_eq!(registry.take_warnings().len(), 1);

        assert_eq!(
            *server.log.lock().unwrap(),
            [
                "/a/b 200",
                "/a/b 304",
                "/a/b 200",
                "/missing 404",
                "/a/b 500",
                "/a/b 500",
                "/not-cached 500",
                "/other 200"
            ]
        );
    }

    #[test]
    fn a_busy_server_is_asked_again() {
        let temp = tempfile::tempdir().unwrap();
        let server = serve("busy");
        let registry = Registry::new(Source::Remote(server.url.clone()), temp.path());
        let file = registry.file("a").unwrap().unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), "back");
        assert_eq!(*server.log.lock().unwrap(), ["/a 503", "/a 200"]);
        assert!(registry.take_warnings().is_empty());

        // With a cached copy, reel doesn't wait and keeps the tries for other files.
        *server.body.lock().unwrap() = "busy";
        let file = registry.file("a").unwrap().unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), "back");
        assert_eq!(registry.retries.get(), 1);
        assert_eq!(server.log.lock().unwrap().last().unwrap(), "/a 503");
        assert_eq!(registry.take_warnings().len(), 1);

        // The tries are used up.
        registry.retries.set(RETRY_DELAYS.len());
        *server.body.lock().unwrap() = "busy";
        assert!(registry.file("b").is_err());
    }

    #[test]
    fn offline_uses_the_cache_of_the_same_registry() {
        let temp = tempfile::tempdir().unwrap();
        // Nothing listens on the port once the listener is dropped.
        let address = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let registry = Registry::new(Source::Remote(format!("http://{address}")), temp.path());
        assert!(registry.file("registry.yaml").is_err());
        assert!(registry.offline.get());

        let cached = registry.cache.join("files/registry.yaml");
        fsutil::write_atomic(&cached, REGISTRY.as_bytes(), 0o644, true).unwrap();
        // The failure above was for a file without a copy, so the warning is still due.
        assert!(registry.index().is_ok() && registry.index().is_ok());
        assert_eq!(registry.take_warnings().len(), 1);

        let other = Registry::new(Source::Remote(format!("http://{address}/x")), temp.path());
        assert!(other.index().is_err());
    }
}
