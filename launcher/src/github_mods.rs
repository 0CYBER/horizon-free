//! Native mods installed from a GitHub link (docs/modding/src/how-to/native-mods.md, "Install from GitHub"), so an
//! author can ship a version without a registry pull request. The link names a repository (its
//! latest release), a release tag, a branch or tag (`tree/`) or a commit. It is resolved through
//! GitHub's public API to exact **release assets** (each `.hmod`, kept by its SHA-256) or an exact
//! **commit** (the archive of that commit, whose mod folder is packed into a `.hmod`), never to a
//! branch that moves. The result passes the checks the registry's `.hmod`s pass
//! (`horizon_platform::mod_package::index::native::Bundle::read`) before anything is installed, and the origin is
//! kept beside the file (`horizon-native-mods/<id>.origin.json`) for "check for updates".
//!
//! Nothing here runs the mod's code, and nothing here trusts it: the registry has not reviewed it.
//! Callers show [`WARNING`] and ask first (`--trust-native-code`).
mod release;

use self::release::fetch_release;
use crate::backend;
use crate::browser::java;
use crate::native_mods::{self, Bundle, INSTALLED};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a player is told before a mod from GitHub is installed.
pub const WARNING: &str = "Not reviewed by the Horizon registry. Native mods run with full access to this computer. Read the source first.";

/// The most a release asset or a mod's archive may be.
const MAX_ASSET: u64 = 64 << 20;
const MAX_ARCHIVE: u64 = 256 << 20;
/// How deep below the archive's root a mod folder is looked for.
const DEPTH: usize = 6;

/// What a link points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The repository: its latest release, else its default branch.
    Latest,
    /// The head of the default branch (what a mod installed from a commit is updated to).
    Head,
    /// `releases/tag/<tag>`: that release, else the tag itself.
    Tag(String),
    /// `tree/<ref>`: a branch, tag or commit.
    Ref(String),
    /// `commit/<sha>`.
    Commit(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub owner: String,
    pub repo: String,
    pub target: Target,
}

fn plain(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// `text` with its `%XX` escapes read, or None when one is broken or they don't spell UTF-8.
fn unescaped(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let digit = |b: Option<u8>| char::from(b?).to_digit(16);
        let (high, low) = (digit(bytes.next())?, digit(bytes.next())?);
        out.push((high << 4 | low) as u8);
    }
    String::from_utf8(out).ok()
}

/// A ref (branch, tag, sha) as GitHub names them: no spaces, no `..`, nothing a URL would read.
fn ref_ok(r: &str) -> bool {
    !r.is_empty()
        && !r.contains("..")
        && r != "@"
        && !r.contains("@{")
        && !r.starts_with('/')
        && !r.ends_with('/')
        && r.bytes().all(|b| {
            b.is_ascii_graphic()
                && !matches!(
                    b,
                    b'?' | b'#' | b'%' | b'\\' | b'*' | b'^' | b'~' | b':' | b'['
                )
        })
}

/// Parses `https://github.com/<owner>/<repo>[/releases/tag/<tag> | /tree/<ref> | /commit/<sha>]`.
pub fn parse(text: &str) -> Result<Link, String> {
    let bad = || {
        format!(
            "{:?} is not a GitHub link: use https://github.com/<owner>/<repo>, or .../releases/tag/<tag>, .../tree/<ref> or .../commit/<sha>.",
            text.trim()
        )
    };
    let text = text.trim();
    let rest = text
        .strip_prefix("https://github.com/")
        .or_else(|| text.strip_prefix("https://www.github.com/"))
        .ok_or_else(bad)?;
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let mut parts = rest.trim_end_matches('/').splitn(3, '/');
    let owner = parts.next().unwrap_or_default();
    let repo = parts.next().unwrap_or_default();
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if !plain(owner) || !plain(repo) {
        return Err(bad());
    }
    let target = match parts.next() {
        None => Target::Latest,
        Some(tail) => {
            let tail = tail.trim_end_matches('/');
            // GitHub's own links escape some characters of a name: v1.2+26.3 reads v1.2%2B26.3.
            let value = |prefix: &str| {
                tail.strip_prefix(prefix)
                    .and_then(unescaped)
                    .filter(|v| ref_ok(v))
            };
            if let Some(tag) = value("releases/tag/") {
                Target::Tag(tag)
            } else if let Some(r) = value("tree/") {
                Target::Ref(r)
            } else if let Some(sha) = tail.strip_prefix("commit/").filter(|v| {
                (7..=40).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_hexdigit()) && ref_ok(v)
            }) {
                Target::Commit(if sha.bytes().any(|b| b.is_ascii_uppercase()) {
                    sha.to_ascii_lowercase()
                } else {
                    sha.to_owned()
                })
            } else if matches!(tail, "releases" | "releases/latest") {
                Target::Latest
            } else {
                return Err(bad());
            }
        }
    };
    Ok(Link {
        owner: owner.into(),
        repo: repo.into(),
        target,
    })
}

/// A release's file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    /// The SHA-256 GitHub reports for it (`digest`), when it does: the download must match.
    pub sha256: Option<String>,
}

/// A link resolved to something exact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub owner: String,
    pub repo: String,
    /// The release it came from, if any.
    pub tag: Option<String>,
    /// The full commit: what the source link names, and what a commit install fetches.
    pub commit: String,
    /// The release's candidate `.hmod` files, in API order. Their contents decide which is native.
    pub assets: Vec<Asset>,
}

impl Resolved {
    pub fn name(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    /// `owner/repo @ tag` for a release, `owner/repo @ 7-digit sha` for a commit.
    pub fn label(&self) -> String {
        label(&self.owner, &self.repo, self.tag.as_deref(), &self.commit)
    }

    /// Where to read exactly what would be installed.
    pub fn source_url(&self) -> String {
        source_url(&self.owner, &self.repo, &self.commit)
    }
}

fn label(owner: &str, repo: &str, tag: Option<&str>, commit: &str) -> String {
    match tag {
        Some(tag) => format!("{owner}/{repo} @ {tag}"),
        None => format!("{owner}/{repo} @ {}", &commit[..commit.len().min(7)]),
    }
}

pub fn source_url(owner: &str, repo: &str, commit: &str) -> String {
    format!("https://github.com/{owner}/{repo}/tree/{commit}")
}

/// GitHub's JSON for an API path (`repos/...`); `None` when it answers 404.
pub type Api<'a> = &'a dyn Fn(&str) -> Result<Option<serde_json::Value>, String>;

/// The real API, unauthenticated (`HORIZON_GITHUB_TOKEN` is used when set, for CI).
pub fn api(path: &str) -> Result<Option<serde_json::Value>, String> {
    let url = format!("https://api.github.com/{path}");
    match backend::get_unless_missing(&url) {
        Ok(Some(response)) => response.into_json().map(Some).map_err(|e| e.to_string()),
        Ok(None) => Ok(None),
        Err(crate::download_retry::Failure::GitHubRateLimit) => Err(RATE_LIMIT.into()),
        Err(e) => Err(e.into()),
    }
}

const RATE_LIMIT: &str =
    "GitHub's rate limit for anonymous requests was reached. Try again in a few minutes.";

/// Percent-encodes a ref for a URL path, keeping its `/`.
fn encode(r: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let escapes = r
        .bytes()
        .filter(
            |b| !matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/'),
        )
        .count();
    let mut out = String::with_capacity(r.len() + 2 * escapes);
    for b in r.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' => {
                out.push(b as char)
            }
            _ => {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0xf) as usize] as char);
            }
        }
    }
    out
}

fn commit_of(api: Api, link: &Link, reference: &str) -> Result<String, String> {
    let path = format!(
        "repos/{}/{}/commits/{}",
        link.owner,
        link.repo,
        encode(reference)
    );
    let found = api(&path)?.ok_or_else(|| {
        format!(
            "{}/{} has no commit, tag or branch {reference}.",
            link.owner, link.repo
        )
    })?;
    found["sha"]
        .as_str()
        .filter(|s| horizon_platform::mod_package::manifest::revision(s))
        .map(str::to_owned)
        .ok_or_else(|| format!("GitHub did not name the commit of {reference}."))
}

fn default_head(api: Api, link: &Link) -> Result<String, String> {
    let repo = api(&format!("repos/{}/{}", link.owner, link.repo))?
        .ok_or_else(|| format!("{}/{} doesn't exist, or is private.", link.owner, link.repo))?;
    let branch = repo["default_branch"]
        .as_str()
        .ok_or("GitHub did not name the default branch.")?;
    commit_of(api, link, branch)
}

/// Whether `url` is a release file of `link`'s own repository. GitHub answers a link whatever its
/// letter case and spells the owner and the repository its own way (#18167); the rest is exact.
fn own_release_file(url: &str, link: &Link) -> bool {
    let Some(rest) = url.strip_prefix("https://github.com/") else {
        return false;
    };
    let mut parts = rest.splitn(3, '/');
    let (Some(owner), Some(repo), Some(file)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    owner.eq_ignore_ascii_case(&link.owner)
        && repo.eq_ignore_ascii_case(&link.repo)
        && file.starts_with("releases/download/")
}

/// The release's mod packages, validated after download.
fn assets(release: &serde_json::Value, link: &Link) -> Vec<Asset> {
    let list = release["assets"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    list.iter()
        .filter(|a| a["name"].as_str().is_some_and(|n| n.ends_with(".hmod")))
        .filter_map(|a| {
            let url = a["browser_download_url"].as_str()?;
            let name = a["name"].as_str()?;
            // Only this repository's own release files; check before cloning either string.
            own_release_file(url, link).then(|| Asset {
                name: name.to_owned(),
                url: url.to_owned(),
                // Only a missing or null digest means "no checksum". A malformed digest
                // must fail the comparison if and only if we reach this file.
                sha256: (!a["digest"].is_null()).then(|| {
                    a["digest"]
                        .as_str()
                        .and_then(|d| d.strip_prefix("sha256:"))
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                }),
            })
        })
        .collect()
}

fn from_release(api: Api, link: &Link, release: &serde_json::Value) -> Result<Resolved, String> {
    let tag = release["tag_name"]
        .as_str()
        .ok_or("GitHub did not name the release's tag.")?
        .to_owned();
    let assets = assets(release, link);
    Ok(Resolved {
        owner: link.owner.clone(),
        repo: link.repo.clone(),
        commit: commit_of(api, link, &tag)?,
        tag: Some(tag),
        assets,
    })
}

fn at_commit(commit: String, link: &Link) -> Resolved {
    Resolved {
        owner: link.owner.clone(),
        repo: link.repo.clone(),
        tag: None,
        commit,
        assets: Vec::new(),
    }
}

/// Resolves `link` to exact release candidates or a commit, through `api`.
pub fn resolve(link: &Link, api: Api) -> Result<Resolved, String> {
    match &link.target {
        Target::Latest => {
            match api(&format!(
                "repos/{}/{}/releases/latest",
                link.owner, link.repo
            ))? {
                Some(release) => from_release(api, link, &release),
                None => Ok(at_commit(default_head(api, link)?, link)),
            }
        }
        Target::Head => Ok(at_commit(default_head(api, link)?, link)),
        Target::Tag(tag) => {
            match api(&format!(
                "repos/{}/{}/releases/tags/{}",
                link.owner,
                link.repo,
                encode(tag)
            ))? {
                Some(release) => from_release(api, link, &release),
                None => Ok(at_commit(commit_of(api, link, tag)?, link)),
            }
        }
        Target::Ref(r) | Target::Commit(r) => Ok(at_commit(commit_of(api, link, r)?, link)),
    }
}

/// Where a mod came from, kept beside it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub id: String,
    pub version: String,
    pub owner: String,
    pub repo: String,
    /// The release it came from, when it is a release's asset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    pub commit: String,
    /// The release asset's name, when it came from one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// The SHA-256 of the installed `.hmod`.
    pub sha256: String,
}

impl Origin {
    /// "from GitHub: owner/repo @ tag" (or the commit's first 7 digits).
    pub fn label(&self) -> String {
        label(&self.owner, &self.repo, self.tag.as_deref(), &self.commit)
    }

    pub fn source_url(&self) -> String {
        source_url(&self.owner, &self.repo, &self.commit)
    }

    /// What its update is read from: the latest release for a mod from a release, the default
    /// branch's head for one from a commit.
    pub fn follows(&self) -> Link {
        Link {
            owner: self.owner.clone(),
            repo: self.repo.clone(),
            target: match self.tag {
                Some(_) => Target::Latest,
                None => Target::Head,
            },
        }
    }
}

/// Whether the tracked tag or commit changed. The package ID is checked only after consent.
pub fn is_update(origin: &Origin, latest: &Resolved) -> bool {
    match (&origin.tag, &latest.tag) {
        (Some(have), Some(new)) => have != new,
        // A release's mod whose repository now has no release asset to follow.
        (Some(_), None) => false,
        (None, _) => origin.commit != latest.commit,
    }
}

/// A mod ready to install: its `.hmod` was read and checked, nothing run.
#[derive(Clone, Debug)]
pub struct Packed {
    pub id: String,
    pub version: String,
    pub file: PathBuf,
    // A pending choice or dependency approval keeps its own files alive across clones.
    _staging: Arc<tempfile::TempDir>,
    pub sha256: String,
    /// The exact release asset selected, if not packed from a source archive.
    asset: Option<String>,
    /// The mods this one's manifest requires (its `[dependencies]`, not optional, for the
    /// client side), resolved by the installer before anything is committed.
    pub requirements: Vec<Requirement>,
}

fn sha256(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for &b in digest.iter() {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

fn scratch(name: &str) -> PathBuf {
    native_mods::root().join("github").join(name)
}

/// A scratch folder no other plan or commit shares: two operations under one launcher folder
/// must not delete each other's downloads or backups.
fn unique_scratch(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    scratch(&format!("{name}-{}-{nanos}", std::process::id()))
}

fn staging(root: &Path) -> Result<tempfile::TempDir, String> {
    fs::create_dir_all(root)
        .and_then(|()| tempfile::tempdir_in(root))
        .map_err(|e| format!("{}: {e}", root.display()))
}

/// Reads `bytes` as `.hmod`, with the registry's checks, into a file owned by this package.
fn checked(bytes: &[u8], dir: &Path) -> Result<Packed, String> {
    let sum = sha256(bytes);
    let stage = staging(dir)?;
    let file = stage.path().join(format!("{}.hmod", &sum[..16]));
    fs::write(&file, bytes).map_err(|e| format!("{}: {e}", file.display()))?;
    let facts = horizon_platform::mod_package::index::inspect(
        &horizon_platform::mod_package::index::Kind::NativeMod,
        &file,
    )?;
    let bundle = horizon_platform::mod_package::index::native::Bundle::read(&file)?;
    let requirements = requirements_of(&bundle.manifest);
    Ok(Packed {
        id: facts.id.expect("native bundle has an id"),
        version: facts.version.expect("native bundle has a version"),
        file,
        _staging: Arc::new(stage),
        sha256: sum,
        asset: None,
        requirements,
    })
}

/// Every flat native project under `root`, using the same reader as native-build.
/// A mod's folder is not searched further.
pub fn find_mods(root: &Path) -> Result<Vec<Bundle>, String> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<Bundle>) -> Result<(), String> {
        if let Some(found) = native_mods::bundle_in(dir)? {
            out.push(found);
            return Ok(());
        }
        if depth == 0 {
            return Ok(());
        }
        let mut dirs: Vec<PathBuf> = fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                !name.starts_with('.') && name != "target" && name != "node_modules"
            })
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for sub in dirs {
            walk(&sub, depth - 1, out)?;
        }
        Ok(())
    }
    let mut found = Vec::new();
    walk(root, DEPTH, &mut found)?;
    found.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    Ok(found)
}

/// Deterministically package a validated flat mod project.
pub fn pack(bundle: &Bundle) -> Result<Vec<u8>, String> {
    horizon_platform::mod_package::Package::pack_directory(&bundle.dir)
}

fn download(url: &str) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    backend::get(url)?
        .into_reader()
        .take(MAX_ASSET + 1)
        .read_to_end(&mut body)
        .map_err(|e| format!("Download interrupted: {e}"))?;
    if body.len() as u64 > MAX_ASSET {
        return Err("The file is bigger than 64 MiB: not a native mod bundle.".into());
    }
    Ok(body)
}

/// Downloads what `found` names and checks it: the release's first matching native `.hmod` (each examined
/// file's SHA-256 compared with GitHub's when it reports one), else the mods of the commit's
/// archive, each packed. A repository of several source mods gives several `Packed`.
/// Nothing is installed.
pub fn fetch(found: &Resolved, only: Option<&str>) -> Result<Vec<Packed>, String> {
    let dir = scratch("imports");
    if !found.assets.is_empty() {
        return Ok(vec![fetch_release(found, &dir, only, download)?]);
    }
    let url = format!(
        "https://codeload.github.com/{}/{}/tar.gz/{}",
        found.owner, found.repo, found.commit
    );
    let source = staging(&dir)?;
    let top = native_mods::unpack_archive(&url, &source.path().join("source"), MAX_ARCHIVE)?;
    let mods = find_mods(&top)?;
    if mods.is_empty() {
        return Err(format!(
            "{} holds no native mod (horizon-mod.toml and Cargo.toml).",
            found.label()
        ));
    }
    mods.iter()
        .map(|m| checked(&pack(m)?, &dir).map_err(|e| format!("{}: {e}", m.manifest.id)))
        .collect()
}

/// Which of `found` to install: the one named, all of them, or the only one. Several with no
/// choice is an error that lists them.
pub fn choose<'a>(
    found: &'a [Packed],
    id: Option<&str>,
    all: bool,
) -> Result<Vec<&'a Packed>, String> {
    if let Some(id) = id {
        return found
            .iter()
            .find(|p| p.id == id)
            .map(|p| vec![p])
            .ok_or_else(|| format!("No mod {id} there. It holds: {}.", ids(found)));
    }
    match found {
        [one] => Ok(vec![one]),
        _ if all => Ok(found.iter().collect()),
        _ => Err(format!(
            "It holds {} mods: {}. Pick one (--mod ID) or install them all (--all).",
            found.len(),
            ids(found)
        )),
    }
}

fn ids(found: &[Packed]) -> String {
    let mut out = String::new();
    for (i, p) in found.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&p.id);
    }
    out
}

/// One required mod as a manifest declares it: an id, the versions that satisfy it, and the
/// exact file's SHA-256 when a registry pin fixes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Requirement {
    pub id: String,
    pub requirement: semver::VersionReq,
    pub pin_sha256: Option<String>,
}

impl Requirement {
    pub fn new(id: &str, text: &str) -> Result<Self, String> {
        Ok(Self {
            id: id.to_owned(),
            requirement: semver::VersionReq::parse(text)
                .map_err(|e| format!("{id} {text:?}: {e}"))?,
            pin_sha256: None,
        })
    }

    /// The exact version `version` of `id`, pinned to its file's SHA-256 (a registry `v.requires`).
    pub fn exact(id: &str, version: &str, sha256: &str) -> Result<Self, String> {
        let version = horizon_platform::mod_package::dependencies::parse_version(version)
            .map_err(|e| format!("{id} {version:?}: {e}"))?;
        Self::new(id, &format!("={version}")).map(|mut r| {
            r.pin_sha256 = Some(sha256.to_owned());
            r
        })
    }

    fn matches(&self, version: &str, sha256: Option<&str>) -> bool {
        let Ok(version) = horizon_platform::mod_package::dependencies::parse_version(version)
        else {
            return false;
        };
        if !self.requirement.matches(&version) {
            return false;
        }
        match &self.pin_sha256 {
            None => true,
            Some(pin) => sha256.is_some_and(|h| pin.eq_ignore_ascii_case(h)),
        }
    }
}

/// The required mods a manifest declares on the client side: its `[dependencies]`, without the
/// optional ones (an optional mod may be absent) and without server-only ones (this installer
/// puts mods into a client instance).
pub fn requirements_of(manifest: &horizon_platform::mod_package::Manifest) -> Vec<Requirement> {
    horizon_platform::mod_package::dependencies::from_manifest(
        &manifest.dependencies,
        horizon_platform::mod_package::manifest::Side::Client,
    )
    .into_iter()
    .filter(|d| !d.optional)
    .map(|d| Requirement {
        id: d.id,
        requirement: d.requirement,
        pin_sha256: None,
    })
    .collect()
}

/// A mod whose requirements the installer follows: one being installed, or one already fetched
/// from the registry and checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub version: String,
    pub sha256: Option<String>,
    pub requirements: Vec<Requirement>,
}

/// A mod already in a game folder, turned on or off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledMod {
    pub id: String,
    pub version: String,
    pub enabled: bool,
    pub sha256: Option<String>,
    /// What its manifest requires: checked when a requirement is satisfied by it.
    pub requirements: Vec<Requirement>,
}

/// A registry mod to install: an exact version, pinned to its file's SHA-256.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedDep {
    pub id: String,
    pub version: String,
    pub sha256: String,
}

/// An installed mod that is turned off and a requirement turns on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnOn {
    pub id: String,
    pub version: String,
}

/// What installing the selected mods also takes, beside the selected mods themselves:
/// registry mods to install (dependencies first) and installed mods to turn on. An empty plan
/// is exactly the selected mods, as installs were before requirements were resolved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub install: Vec<ResolvedDep>,
    pub enable: Vec<TurnOn>,
    /// Installed mods that satisfied a requirement because they were already on: the commit
    /// checks they are still on, at that version, before installing against them.
    pub assumed: Vec<TurnOn>,
}

impl Plan {
    pub fn needs_approval(&self) -> bool {
        !self.install.is_empty() || !self.enable.is_empty()
    }
}

/// One installable version a catalogue offers, newest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogueVersion {
    pub version: String,
    pub sha256: String,
    pub requirements: Vec<Requirement>,
}

/// Where required mods that aren't already in play can come from.
pub trait Catalogue {
    /// The installable versions of `id`; None when the catalogue has no such mod.
    fn versions(&self, id: &str) -> Result<Option<Vec<CatalogueVersion>>, String>;
}

type ManifestProbe<'a> = dyn FnMut(&ResolvedDep) -> Result<Option<Vec<Requirement>>, String> + 'a;

struct ResolveCtx<'a> {
    probe: &'a mut ManifestProbe<'a>,
    selected: std::collections::HashMap<&'a str, &'a Node>,
    chosen: std::collections::HashMap<&'a str, &'a Node>,
    installed: std::collections::HashMap<&'a str, &'a InstalledMod>,
    catalogue: &'a dyn Catalogue,
    done: std::collections::HashSet<String>,
    install: Vec<ResolvedDep>,
    enable: Vec<TurnOn>,
    assumed: Vec<TurnOn>,
}

impl ResolveCtx<'_> {
    fn visit(&mut self, node: &Node, stack: &mut Vec<String>) -> Result<(), String> {
        if self.done.contains(&node.id) {
            return Ok(());
        }
        if stack.iter().any(|id| id == &node.id) {
            return Err(format!(
                "Mod dependency cycle: {} -> {}",
                stack.join(" -> "),
                node.id
            ));
        }
        stack.push(node.id.clone());
        let mut result = Ok(());
        for req in &node.requirements {
            result = self.require(&node.id, req, stack);
            if result.is_err() {
                break;
            }
        }
        stack.pop();
        result?;
        self.done.insert(node.id.clone());
        Ok(())
    }

    fn require(
        &mut self,
        owner: &str,
        req: &Requirement,
        stack: &mut Vec<String>,
    ) -> Result<(), String> {
        if stack.iter().any(|id| id == &req.id) {
            return Err(format!(
                "Mod dependency cycle: {} -> {}",
                stack.join(" -> "),
                req.id
            ));
        }
        if let Some(dep) = self.install.iter().find(|d| d.id == req.id).cloned() {
            return if req.matches(&dep.version, Some(&dep.sha256)) {
                Ok(())
            } else {
                Err(format!(
                    "{owner} requires {} {}, but the registry version to install is {}.",
                    req.id, req.requirement, dep.version
                ))
            };
        }
        if let Some(node) = self.selected.get(req.id.as_str()).copied() {
            if !req.matches(&node.version, node.sha256.as_deref()) {
                return Err(format!(
                    "{owner} requires {} {}, but the selected {} is {}.",
                    req.id, req.requirement, req.id, node.version
                ));
            }
            // A selected mod's own requirements still resolve here, so a cycle
            // among the selected mods is named instead of slipping through.
            let node = node.clone();
            return self.visit(&node, stack);
        }
        if let Some(node) = self.chosen.get(req.id.as_str()).copied() {
            if !req.matches(&node.version, node.sha256.as_deref()) {
                return Err(format!(
                    "{owner} requires {} {}, but the registry version to install is {}.",
                    req.id, req.requirement, node.version
                ));
            }
            let node = node.clone();
            self.visit(&node, stack)?;
            if !self.install.iter().any(|d| d.id == node.id) {
                self.install.push(ResolvedDep {
                    id: node.id.clone(),
                    version: node.version.clone(),
                    sha256: node.sha256.clone().unwrap_or_default(),
                });
            }
            return Ok(());
        }
        if let Some(m) = self.installed.get(req.id.as_str()).copied() {
            if req.matches(&m.version, m.sha256.as_deref()) {
                // The installed mod's own requirements still have to hold: turning it on
                // with one missing would fail the build's dependency check.
                let node = Node {
                    id: m.id.clone(),
                    version: m.version.clone(),
                    sha256: m.sha256.clone(),
                    requirements: m.requirements.clone(),
                };
                self.visit(&node, stack)?;
                let list = if m.enabled {
                    &mut self.assumed
                } else {
                    &mut self.enable
                };
                if !list.iter().any(|e| e.id == m.id) {
                    list.push(TurnOn {
                        id: m.id.clone(),
                        version: m.version.clone(),
                    });
                }
                return Ok(());
            }
            return Err(if m.enabled {
                format!(
                    "{owner} requires {} {}, but the installed version is {}.",
                    req.id, req.requirement, m.version
                )
            } else {
                format!(
                    "{owner} requires {} {}, but {} {} is installed and turned off.",
                    req.id, req.requirement, m.id, m.version
                )
            });
        }
        let versions = self.catalogue.versions(&req.id)?.ok_or_else(|| {
            format!(
                "{owner} requires {} {}, but {} isn't installed, isn't among the selected mods, and isn't in Horizon's registry.",
                req.id, req.requirement, req.id
            )
        })?;
        for candidate in versions {
            if !req.matches(&candidate.version, Some(&candidate.sha256)) {
                continue;
            }
            let dep = ResolvedDep {
                id: req.id.clone(),
                version: candidate.version,
                sha256: candidate.sha256,
            };
            // Only a proven mismatch skips a candidate. An unverified download
            // aborts planning, and the original range and hash still apply.
            let Some(extra) = (self.probe)(&dep)? else {
                continue;
            };
            let mut requirements = candidate.requirements;
            requirements.extend(extra);
            let node = Node {
                id: dep.id.clone(),
                version: dep.version.clone(),
                sha256: Some(dep.sha256.clone()),
                requirements,
            };
            self.visit(&node, stack)?;
            self.install.push(dep);
            return Ok(());
        }
        Err(format!(
            "{owner} requires {} {}, but Horizon's registry has no matching version of {}.",
            req.id, req.requirement, req.id
        ))
    }
}

/// Resolves the requirements of `selected` (the mods being installed) against the selected set
/// itself, the mods already installed in the game folder and `catalogue`, following chosen
/// registry mods' own requirements too. `chosen` are registry mods already fetched and checked
/// (see [`plan_for`]), whose versions are fixed. Nothing is installed: a requirement nothing
/// satisfies, a version mismatch or a cycle refuses the whole plan.
pub fn resolve_plan(
    selected: &[Node],
    installed: &[InstalledMod],
    chosen: &[Node],
    catalogue: &dyn Catalogue,
) -> Result<Plan, String> {
    plan_with_fetcher(selected, installed, chosen, catalogue, |_| {
        Ok(Some(Vec::new()))
    })
}

fn plan_with_fetcher(
    selected: &[Node],
    installed: &[InstalledMod],
    chosen: &[Node],
    catalogue: &dyn Catalogue,
    mut probe: impl FnMut(&ResolvedDep) -> Result<Option<Vec<Requirement>>, String>,
) -> Result<Plan, String> {
    let mut ctx = ResolveCtx {
        probe: &mut probe,
        selected: selected.iter().map(|n| (n.id.as_str(), n)).collect(),
        chosen: chosen.iter().map(|n| (n.id.as_str(), n)).collect(),
        installed: installed.iter().map(|m| (m.id.as_str(), m)).collect(),
        catalogue,
        done: Default::default(),
        install: Vec::new(),
        enable: Vec::new(),
        assumed: Vec::new(),
    };
    let mut stack = Vec::new();
    for node in selected {
        ctx.visit(node, &mut stack)?;
    }
    Ok(Plan {
        install: ctx.install,
        enable: ctx.enable,
        assumed: ctx.assumed,
    })
}

/// Every mod the game finds in `home`'s mod folders, turned on or off: what a requirement can
/// be satisfied by without installing anything.
pub fn installed_mods(home: &Path) -> Vec<InstalledMod> {
    use horizon_platform::mod_package::{find, mod_list, Package};
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for dir in [mod_list::DIR, mod_list::NATIVE_DIR] {
        for path in find(&home.join(dir)) {
            let Ok(package) = Package::read(&path) else {
                continue;
            };
            let id = package.manifest.id.clone();
            if !seen.insert(id.clone()) {
                continue;
            }
            let hash = path
                .is_file()
                .then(|| fs::read(&path).ok())
                .flatten()
                .filter(|b| (b.len() as u64) <= MAX_ASSET)
                .map(|b| sha256(&b));
            out.push(InstalledMod {
                enabled: java::is_enabled(home, &id),
                version: package.manifest.version.clone(),
                sha256: hash,
                requirements: requirements_of(&package.manifest),
                id,
            });
        }
    }
    out
}

/// Horizon's registry as a [`Catalogue`]: its index's installable versions and exact pins.
struct RegistryCatalogue;

impl Catalogue for RegistryCatalogue {
    fn versions(&self, id: &str) -> Result<Option<Vec<CatalogueVersion>>, String> {
        let Some(candidates) = crate::browser::horizon::candidates(id)? else {
            return Ok(None);
        };
        candidates
            .into_iter()
            .map(|c| {
                c.requires
                    .iter()
                    .map(|r| Requirement::exact(&r.id, &r.version, &r.sha256))
                    .collect::<Result<Vec<_>, _>>()
                    .map(|requirements| CatalogueVersion {
                        version: c.version,
                        sha256: c.sha256,
                        requirements,
                    })
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some)
    }
}

/// The plan for installing `selected` into `home`: every required mod resolved and, for a
/// registry mod that must be installed, downloaded and checked against the registry index so
/// that what its manifest itself requires is in the plan too. Nothing in `home` changes: the
/// caller shows the plan, and [`install_planned`] commits it or nothing.
pub fn plan_for(home: &Path, selected: &[Packed]) -> Result<Plan, String> {
    let selected_nodes: Vec<Node> = selected
        .iter()
        .map(|p| Node {
            id: p.id.clone(),
            version: p.version.clone(),
            sha256: Some(p.sha256.clone()),
            requirements: p.requirements.clone(),
        })
        .collect();
    if selected_nodes.iter().all(|n| n.requirements.is_empty()) {
        return Ok(Plan::default());
    }
    let _game = crate::game_shader_api::for_home(home);
    let installed = installed_mods(home);
    let folder = unique_scratch("registry-requirements");
    fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut refused = std::collections::HashSet::new();
    let plan = plan_with_fetcher(
        &selected_nodes,
        &installed,
        &[],
        &RegistryCatalogue,
        |dep| {
            let dir = folder.join(format!("{}-{}", dep.id, dep.version));
            fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let path = crate::browser::horizon::fetch_verified(
                &dep.id,
                &dep.version,
                &dep.sha256,
                &dir,
                &|_, _| {},
            )?;
            let package = horizon_platform::mod_package::Package::read(&path)
                .map_err(|e| format!("{} {}: {e}", dep.id, dep.version))?;
            if package.manifest.id != dep.id || package.manifest.version != dep.version {
                return Err(format!(
                    "{} {}: the registry file is {} {}, not the mod the index lists.",
                    dep.id, dep.version, package.manifest.id, package.manifest.version
                ));
            }
            if crate::browser::horizon::dependency_refused(
                &dep.id,
                &dep.version,
                &dep.sha256,
                &package,
                &path,
                refused.contains(&dep.id),
            )? {
                refused.insert(dep.id.clone());
                return Ok(None);
            }
            Ok(Some(requirements_of(&package.manifest)))
        },
    );
    let _ = fs::remove_dir_all(&folder);
    plan
}

/// What a folder held before [`install_planned`] committed, kept to put it back on failure.
struct GithubPrior {
    id: String,
    file: PathBuf,
    backup: Option<PathBuf>,
    origin: Option<String>,
    enabled: bool,
}

struct RegistryPrior {
    id: String,
    entry: Option<crate::browser::installed::Entry>,
    backup: Option<PathBuf>,
    enabled: bool,
}

/// The backup holding `file`'s prior bytes, or None when there was no file. A read or copy
/// failure is an error, never absence: rollback would delete the original it couldn't back up.
fn backup_of(file: &Path, backup: &Path) -> Result<Option<PathBuf>, String> {
    match fs::metadata(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", file.display())),
        Ok(_) => {
            fs::copy(file, backup).map_err(|e| format!("{}: {e}", file.display()))?;
            Ok(Some(backup.to_owned()))
        }
    }
}

/// Removes `path` if it exists; a missing file is already gone, any other error is reported.
fn remove_if_present(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Rolls a failed [`install_planned`] back to what each prior snapshot held, best effort: every
/// failure to restore is reported, so the caller can say nothing was installed only when this
/// list is empty.
fn rollback(
    home: &Path,
    github: &[GithubPrior],
    registry: &[RegistryPrior],
    done_registry: &[crate::browser::installed::Entry],
    enable: &[TurnOn],
) -> Vec<String> {
    let mut problems = Vec::new();
    for prior in github.iter().rev() {
        let mut step_problems = Vec::new();
        match &prior.backup {
            Some(backup) => {
                if let Some(parent) = prior.file.parent() {
                    if let Err(e) = fs::create_dir_all(parent) {
                        step_problems.push(format!("{}: {e}", parent.display()));
                    }
                }
                if let Err(e) = fs::copy(backup, &prior.file) {
                    step_problems.push(format!("{}: {e}", prior.file.display()));
                }
                match &prior.origin {
                    Some(text) => {
                        if let Err(e) = fs::write(origin_path(home, &prior.id), text) {
                            step_problems.push(e.to_string());
                        }
                    }
                    None => {
                        if let Err(e) = remove_if_present(&origin_path(home, &prior.id)) {
                            step_problems.push(e);
                        }
                    }
                }
            }
            None => {
                if let Err(e) = remove_if_present(&prior.file) {
                    step_problems.push(e);
                }
                if let Err(e) = remove_if_present(&origin_path(home, &prior.id)) {
                    step_problems.push(e);
                }
            }
        }
        if let Err(e) = java::set_enabled(home, &prior.id, prior.enabled) {
            step_problems.push(e);
        }
        for e in step_problems {
            problems.push(format!("{}: {e}", prior.id));
        }
    }
    for on in enable.iter().rev() {
        if let Err(e) = java::set_enabled(home, &on.id, false) {
            problems.push(format!("{}: {e}", on.id));
        }
    }
    for prior in registry.iter().rev() {
        let result = (|| -> Result<(), String> {
            if done_registry
                .iter()
                .any(|e| e.source == crate::browser::SourceId::Horizon && e.project == prior.id)
            {
                crate::browser::installed::remove_owned(
                    home,
                    crate::browser::SourceId::Horizon,
                    &prior.id,
                )?;
            }
            if let Some(entry) = &prior.entry {
                if let Some(backup) = &prior.backup {
                    let file = home.join(&entry.file);
                    if let Some(parent) = file.parent() {
                        fs::create_dir_all(parent)
                            .map_err(|e| format!("{}: {e}", parent.display()))?;
                    }
                    fs::copy(backup, &file).map_err(|e| format!("{}: {e}", file.display()))?;
                }
                let mut list = crate::browser::installed::Installed::load(home)?;
                if list.find(entry.source, &entry.project).is_none() {
                    list.entries.push(entry.clone());
                    list.save(home)?;
                }
                if let Some(id) = crate::browser::horizon::mod_id(entry) {
                    java::set_enabled(home, id, prior.enabled)?;
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            problems.push(format!("{}: {e}", prior.id));
        }
    }
    problems
}

/// Commits `plan` with the selected GitHub mods: the registry mods it installs (each downloaded
/// and checked against the index again, under its pin), the installed mods it turns on, then the
/// selected mods, all under home's lock and all or nothing. What was there before is kept aside
/// and put back when any step fails, so a failed install leaves no half-installed set behind:
/// an error that says "Nothing was installed" changed nothing in `home`.
pub fn install_planned(
    home: &Path,
    found: &Resolved,
    selected: &[Packed],
    plan: &Plan,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<Origin>, String> {
    install_planned_with(
        home,
        found,
        selected,
        plan,
        progress,
        crate::browser::horizon::install_github_pin,
    )
}

fn install_planned_with<F>(
    home: &Path,
    found: &Resolved,
    selected: &[Packed],
    plan: &Plan,
    progress: &dyn Fn(&str, f32),
    mut install_registry: F,
) -> Result<Vec<Origin>, String>
where
    F: FnMut(
        &str,
        &str,
        &str,
        &Path,
        &dyn Fn(&str, f32),
    ) -> Result<Vec<crate::browser::installed::Entry>, String>,
{
    // Refused before anything moves: a selected mod that would replace a mod that wasn't
    // installed from GitHub stops the whole install, registry deps included.
    for p in selected {
        let target = home.join(INSTALLED).join(format!("{}.hmod", p.id));
        if target.exists() && origin(home, &p.id).is_none() {
            return Err(format!(
                "{} is already installed and not from GitHub: remove it first.",
                p.id
            ));
        }
    }
    let _lock = crate::browser::lock_home(home).map_err(|e| e.to_string())?;
    // Checked against the state the plan was approved for, under the lock: a mod it turns
    // on, or relies on being on, must not have changed while the approval waited.
    let now = installed_mods(home);
    let stale = plan.enable.iter().chain(&plan.assumed).any(|want| {
        match now.iter().find(|m| m.id == want.id) {
            None => true,
            Some(m) => m.version != want.version,
        }
    }) || plan
        .assumed
        .iter()
        .any(|a| !now.iter().any(|m| m.id == a.id && m.enabled));
    if stale {
        return Err("The mods changed since this plan was approved. Check again.".to_owned());
    }
    let backup_dir = unique_scratch(&format!("{}-rollback", found.commit));
    fs::create_dir_all(&backup_dir).map_err(|e| format!("{}: {e}", backup_dir.display()))?;
    // Every snapshot is taken before anything is written: an unavailable backup aborts the
    // commit, so a failed update never deletes the mod it couldn't back up.
    let priors = (|| -> Result<(Vec<GithubPrior>, Vec<RegistryPrior>), String> {
        let read_origin = |id: &str| match fs::read_to_string(origin_path(home, id)) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", origin_path(home, id).display())),
        };
        let github_priors: Vec<GithubPrior> = selected
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let file = home.join(INSTALLED).join(format!("{}.hmod", p.id));
                Ok(GithubPrior {
                    enabled: java::is_enabled(home, &p.id),
                    origin: read_origin(&p.id)?,
                    backup: backup_of(&file, &backup_dir.join(format!("github-{i}.hmod")))?,
                    id: p.id.clone(),
                    file,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let listed = crate::browser::installed::Installed::load(home)?;
        let registry_priors: Vec<RegistryPrior> = plan
            .install
            .iter()
            .enumerate()
            .map(|(i, dep)| {
                let entry = listed
                    .find(crate::browser::SourceId::Horizon, &dep.id)
                    .cloned();
                let (backup, enabled) = match &entry {
                    Some(entry) => (
                        backup_of(
                            &home.join(&entry.file),
                            &backup_dir.join(format!("registry-{i}")),
                        )?,
                        crate::browser::horizon::mod_id(entry)
                            .is_some_and(|id| java::is_enabled(home, id)),
                    ),
                    None => (None, false),
                };
                Ok(RegistryPrior {
                    id: dep.id.clone(),
                    entry,
                    backup,
                    enabled,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok((github_priors, registry_priors))
    })();
    let (github_priors, registry_priors) = match priors {
        Ok(priors) => priors,
        Err(e) => {
            let _ = fs::remove_dir_all(&backup_dir);
            return Err(e);
        }
    };
    let mut done_registry: Vec<crate::browser::installed::Entry> = Vec::new();
    let mut done_enable: Vec<TurnOn> = Vec::new();
    let commit = (|| -> Result<Vec<Origin>, String> {
        for dep in &plan.install {
            progress(&format!("{} {}", dep.id, dep.version), 0.0);
            done_registry.extend(install_registry(
                &dep.id,
                &dep.version,
                &dep.sha256,
                home,
                progress,
            )?);
        }
        for on in &plan.enable {
            if !java::is_enabled(home, &on.id) {
                java::set_enabled(home, &on.id, true)?;
                done_enable.push(on.clone());
            }
        }
        selected.iter().map(|p| install(home, found, p)).collect()
    })();
    match commit {
        Ok(origins) => {
            let _ = fs::remove_dir_all(&backup_dir);
            Ok(origins)
        }
        Err(e) => {
            // Only the changes this commit made are undone: an enable it never reached, or a
            // switch the player flipped while the plan waited, is left as it is.
            let problems = rollback(
                home,
                &github_priors,
                &registry_priors,
                &done_registry,
                &done_enable,
            );
            if problems.is_empty() {
                let _ = fs::remove_dir_all(&backup_dir);
                Err(format!("{e} Nothing was installed."))
            } else {
                // The backups are the only way to restore by hand: keep them.
                Err(format!(
                    "{e} Rolling back also failed (backups kept in {}): {}",
                    backup_dir.display(),
                    problems.join("; ")
                ))
            }
        }
    }
}

fn origin_path(home: &Path, id: &str) -> PathBuf {
    home.join(INSTALLED).join(format!("{id}.origin.json"))
}

/// The origin of mod `id` installed in `home`, if it came from GitHub.
pub fn origin(home: &Path, id: &str) -> Option<Origin> {
    serde_json::from_str(&fs::read_to_string(origin_path(home, id)).ok()?).ok()
}

/// Every mod of `home` installed from GitHub.
pub fn origins(home: &Path) -> Vec<Origin> {
    let mut found: Vec<Origin> = fs::read_dir(home.join(INSTALLED))
        .map(|dir| {
            dir.flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".origin.json"))
                .filter_map(|e| serde_json::from_str(&fs::read_to_string(e.path()).ok()?).ok())
                .collect()
        })
        .unwrap_or_default();
    found.sort_by(|a: &Origin, b| a.id.cmp(&b.id));
    found
}

/// Installs `packed` (from `found`) into the game folder `home`, turns it on and records where
/// it came from. A mod from the registry or the player's own is never replaced; one from GitHub
/// is (that is how it updates).
pub fn install(home: &Path, found: &Resolved, packed: &Packed) -> Result<Origin, String> {
    let _lock = crate::browser::lock_home(home).map_err(|e| e.to_string())?;
    let target = home.join(INSTALLED).join(format!("{}.hmod", packed.id));
    if target.exists() && origin(home, &packed.id).is_none() {
        return Err(format!(
            "{} is already installed and not from GitHub: remove it first.",
            packed.id
        ));
    }
    fs::create_dir_all(home.join(INSTALLED)).map_err(|e| e.to_string())?;
    fs::copy(&packed.file, &target).map_err(|e| format!("{}: {e}", target.display()))?;
    let record = Origin {
        id: packed.id.clone(),
        version: packed.version.clone(),
        owner: found.owner.clone(),
        repo: found.repo.clone(),
        tag: packed.asset.as_ref().and_then(|_| found.tag.clone()),
        commit: found.commit.clone(),
        asset: packed.asset.clone(),
        sha256: packed.sha256.clone(),
    };
    let text = serde_json::to_string_pretty(&record).map_err(|e| e.to_string())?;
    let path = origin_path(home, &packed.id);
    fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    java::set_enabled(home, &packed.id, true)?;
    let _ = fs::remove_file(&packed.file);
    Ok(record)
}

/// Removes mod `id` installed from GitHub; false when it wasn't.
pub fn remove(home: &Path, id: &str) -> Result<bool, String> {
    remove_with(home, id, true)
}

/// Removes the untracked native file `row`: through [`remove`] when it came from GitHub, else as
/// a file. A retired `[[inject]]` file whose id another mod shares keeps `mod.<id>`, which is
/// that other mod's setting too.
pub fn remove_installed(home: &Path, row: &crate::native_status::Installed) -> Result<(), String> {
    if row.origin.is_none() {
        return fs::remove_file(home.join(&row.file)).map_err(|e| e.to_string());
    }
    remove_with(home, &row.id, !row.shares_id()).map(|_| ())
}

fn remove_with(home: &Path, id: &str, turn_off: bool) -> Result<bool, String> {
    let _lock = crate::browser::lock_home(home).map_err(|e| e.to_string())?;
    if origin(home, id).is_none() {
        return Ok(false);
    }
    for path in [
        origin_path(home, id),
        home.join(INSTALLED).join(format!("{id}.hmod")),
    ] {
        if let Err(e) = fs::remove_file(&path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(format!("{}: {e}", path.display()));
            }
        }
    }
    if turn_off {
        java::set_enabled(home, id, false)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests;
