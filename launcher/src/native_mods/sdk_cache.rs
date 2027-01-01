//! The mod SDK of one game build, as the launcher fetches and keeps it (SDK design §1, §3, §4,
//! §14): its signed index, `sdk.json`, first; then only the slices the instance's route needs,
//! each unpacked into a folder of its own by [`sdk::unpack`] and used again after a cheap stamp
//! check; and the small files the fit test and planning read (`surface.json`, `build-data`).
//!
//! Where it comes from: `(sdk-<build id>, <file>)` from the bases the releases list names, or
//! `HORIZON_SDK_BASE` ([`BASE_VAR`]): a URL (a mirror) or a folder (a copy for offline use). Every
//! base is checked the same way: `SHA256SUMS` signed by the current release keys for the tag
//! `sdk-<build id>`, `sdk.json`'s SHA-256 in it, then each file's size and SHA-256 in
//! `sdk.json`. A game release carries a copy of its SDK's `sdk.json` under the same signature
//! scheme, and that copy is where the game's build id comes from ([`build_of`]).
//!
//! What is kept, under the launcher's native build folder:
//! - `sdk/<build id>/`: `sdk.json` (as verified), `surface.json`, `build-data/`; a few MB, kept,
//!   so a mod's fit is told without a download once a build was seen.
//! - `sdk/versions/<game version>`: the build id that version's release named.
//! - `prebuilt/<build id>-<target>[-server]/`: the compiled slices (`runtime/`, `api/`,
//!   `engine/`), each with `<slice>.stamp` beside it, written while the build lease is held; the
//!   folder is one storage unit, evicted whole with what an unpack left in it (`.partial`,
//!   `.lock`, a download).
use super::prebuilt::{Package, Route};
use super::Target;
use crate::i18n::{tr, trf};
use crate::rust_toolchain;
use horizon_platform::mod_package::mod_surface;
use horizon_platform::mod_package::sdk::{self, Asset, Index, Kind, Side, INDEX};
use horizon_release_sign::{PublicKey, SIGNATURE, SIGNATURE_V2, SUMS};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Replaces the base SDK releases are read from: a URL, or a folder holding `sdk-<build id>/`
/// folders (and game releases' folders, for their build ids).
pub const BASE_VAR: &str = "HORIZON_SDK_BASE";
/// The most an index, checksum list or signature file is read to, in bytes.
const SMALL: u64 = 1 << 20;
/// The most a slice or the build data unpacks to: a corrupt or hostile archive stops there.
const UNPACKED_LIMIT: u64 = 8 << 30;
/// What [`sdk::unpack`]'s destination gets beside it once it is unpacked and listed.
const STAMP_SUFFIX: &str = ".stamp";

/// Why an SDK can't be used. Every reader of downloaded bytes here ends in one of these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The build has no mod SDK (its SDK build failed or is still running).
    NoSdk { build: String },
    /// The base can't be reached and what is needed isn't kept: `bytes` to download, when known,
    /// and `why` the list naming the bases could not be fetched, when that is what failed.
    Offline {
        build: String,
        bytes: Option<u64>,
        why: Option<String>,
    },
    /// The SDK's signature or checksums don't hold: never used.
    Unsigned { build: String, why: String },
    /// The SDK is newer than this launcher reads (`what`: its schema, package format, Rust or a
    /// kind it does not know).
    UpdateLauncher { build: String, what: String },
    /// The SDK was made with an older Rust than this launcher compiles with.
    OlderRust { build: String, rust: String },
    /// A file of the SDK was refused: why, by name.
    Refused { build: String, why: String },
    /// No managed compiler or published SDK supports this computer and side.
    Host,
    /// Reading or writing the launcher's copy failed.
    Cache(String),
    /// The player stopped the build: said as [`super::CANCELLED`], word for word, so the card
    /// shows no error for it.
    Cancelled,
}

/// What a player can do about a refusal other than waiting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WayOn {
    /// Play another game build (instance settings, Installation).
    OtherBuild,
    /// The problem is Horizon's: report it.
    Report,
    /// Nothing is wrong but the connection: build again once it is back.
    Retry,
}

/// The way on a refusal's `text` offers, found from the sentences it was written with (a build
/// reaches the player as text only).
pub fn way_on(text: &str) -> Option<WayOn> {
    // An offline refusal's size, when known, sits after the build: its opening says it all.
    let offline_opening = |text: &str| {
        let probe = Refusal::Offline {
            build: "\0".to_owned(),
            bytes: None,
            why: None,
        }
        .to_string();
        probe
            .split('\0')
            .next()
            .is_some_and(|opening| text.contains(opening))
    };
    let said = |refusal: Refusal| {
        let probe = refusal.to_string();
        probe.split('\0').all(|piece| text.contains(piece))
    };
    let mark = || "\0".to_owned();
    if said(Refusal::NoSdk { build: mark() })
        || said(Refusal::OlderRust {
            build: mark(),
            rust: mark(),
        })
    {
        Some(WayOn::OtherBuild)
    } else if said(Refusal::Unsigned {
        build: mark(),
        why: mark(),
    }) {
        Some(WayOn::Report)
    } else if offline_opening(text) {
        Some(WayOn::Retry)
    } else {
        None
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::NoSdk { build } => trf(
                "The mod tools for {build} aren't ready yet. Pick another version, or try again later.",
                &[("build", build)],
            ),
            Self::Offline { build, bytes: Some(bytes), .. } => trf(
                "Horizon's download server can't be reached, and the mod tools for {build} aren't downloaded yet ({size}). Check your internet connection, then try again.",
                &[("build", build), ("size", &megabytes(*bytes))],
            ),
            Self::Offline { build, bytes: None, .. } => trf(
                "Horizon's download server can't be reached, and the mod tools for {build} aren't downloaded yet. Check your internet connection, then try again.",
                &[("build", build)],
            ),
            Self::Unsigned { build, .. } => trf(
                "The mod tools for {build} didn't pass Horizon's safety check, so nothing was installed and your game is untouched. Try again later; if it keeps happening, please report it.",
                &[("build", build)],
            ),
            Self::UpdateLauncher { build, what } => trf(
                "The mod tools for {build} need a newer launcher. Update the launcher, then build again.\n({what})",
                &[("build", build), ("what", what)],
            ),
            Self::OlderRust { build, rust } => trf(
                "The mod tools for {build} are older than this launcher can build with. Pick a newer version.\n(Rust {rust}; this launcher builds with {ours})",
                &[("build", build), ("rust", rust), ("ours", rust_toolchain::VERSION)],
            ),
            Self::Refused { build, why } => trf(
                "The mod tools for {build} were refused: {why}",
                &[("build", build), ("why", why)],
            ),
            Self::Host => {
                tr("Native mods can't be built on this computer: Horizon has no game package for its system yet.").into()
            }
            Self::Cache(why) => trf(
                "Could not keep the mod tools: {why}",
                &[("why", why)],
            ),
            Self::Cancelled => super::CANCELLED.into(),
        };
        f.write_str(&text)?;
        match self {
            Self::Offline { why: Some(why), .. } => write!(f, "\n({why})"),
            _ => Ok(()),
        }
    }
}

/// `bytes` as people read a download's size: whole megabytes, at least 1.
fn megabytes(bytes: u64) -> String {
    trf(
        "{count} MB",
        &[("count", &bytes.div_ceil(1_000_000).max(1).to_string())],
    )
}

/// A build as people read it: as the Versions page names its Nightly ("the Nov 13 update"),
/// found from an installed version when the index has no name, else "your Horizon version"
/// (an imported build or a snapshot), never a commit. Anything but a build id (a mod's manifest
/// may say anything) is shown as it is, cut where a character ends.
pub fn shown(commit: &str, nightly: Option<&str>) -> String {
    build_label(commit, nightly).0
}

/// The display label and, only for an unnamed build, its full commit.
fn build_label<'a>(commit: &'a str, nightly: Option<&str>) -> (String, Option<&'a str>) {
    match nightly.map(str::to_owned).or_else(|| nightly_of(commit)) {
        Some(nightly) => (nightly_name(&nightly), None),
        None if super::is_revision(commit) => (tr("your Horizon version").to_owned(), Some(commit)),
        None => (commit.get(..7).unwrap_or(commit).to_owned(), None),
    }
}

/// Translate a previously resolved build name without reading the SDK cache.
pub(crate) fn nightly_name(tag: &str) -> String {
    crate::nightly::update_name(tag).unwrap_or_else(|| tag.to_owned())
}

/// Build `commit`'s Nightly name, from its kept index or an installed version made from it.
pub(crate) fn nightly_of(commit: &str) -> Option<String> {
    if !super::is_revision(commit) {
        return None;
    }
    fs::read(root().join(commit).join(INDEX))
        .ok()
        .and_then(|bytes| Index::build_of(&bytes).ok())
        .and_then(|build| build.nightly)
        .or_else(|| {
            crate::backend::installed()
                .into_iter()
                .find(|tag| tag.starts_with("nightly-") && tag.ends_with(&commit[..7]))
        })
}

/// How the mod's pinned build compares to the instance's build, using locally known Nightlies.
pub(super) fn age(made_for: &str, build: &str) -> super::fit::Age {
    let made_for = nightly_of(made_for);
    let build = nightly_of(build);
    nightly_age(made_for.as_deref(), build.as_deref())
}

pub(super) fn nightly_age(made_for: Option<&str>, build: Option<&str>) -> super::fit::Age {
    use super::fit::Age;
    use std::cmp::Ordering;

    let (Some(made_for), Some(build)) = (made_for, build) else {
        return Age::Unknown;
    };
    if crate::nightly::date_of(made_for).is_none() || crate::nightly::date_of(build).is_none() {
        return Age::Unknown;
    }
    match crate::backend::compare_versions(made_for, build) {
        Ordering::Greater => Age::Newer,
        Ordering::Less => Age::Older,
        Ordering::Equal => Age::Unknown,
    }
}

/// Build `commit`'s name as the Versions page gives it, when it is known here (a kept index, or
/// an installed version). `commit` may come from a mod's manifest: anything but a build id is
/// never looked up.
pub fn name_of(commit: &str) -> Option<String> {
    nightly_of(commit).map(|name| shown(commit, Some(&name)))
}

/// Build `commit` as players read it, for a mod's fit: [`name_of`], else "another Horizon
/// version", never a commit.
pub fn known_name(commit: &str) -> String {
    match name_of(commit) {
        Some(name) => name,
        None if super::is_revision(commit) => {
            crate::i18n::tr("another Horizon version").to_string()
        }
        None => commit.get(..7).unwrap_or(commit).to_owned(),
    }
}

/// Where SDK releases are read from, and what vouches for them in this operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Base {
    from: Source,
    /// The current roles' release keys while their releases list is current (and the debug build's
    /// extra key): what a new download is checked by.
    keys: Vec<PublicKey>,
    /// The current roles' release keys whatever their list's state (and the debug build's extra
    /// key): what checks an entry kept from before. A damaged or superseded list authorises no new
    /// download, but today's roles still say which kept entries hold.
    kept_keys: Vec<PublicKey>,
    /// The current releases list's tags: what it names is taken at its pins.
    listed: Vec<horizon_release_sign::dist::Tag>,
}

/// One place SDK files are asked from.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Source {
    /// The releases list's bases, asked through Horizon's https-only agent, in order.
    Listed(Vec<String>),
    /// [`BASE_VAR`] as an address (`<url>/{tag}/{file}`), asked as it always was.
    Url(String),
    /// `<folder>/<tag>/<file>`.
    Folder(PathBuf),
    /// No network request at all: `HORIZON_DIST` is invalid, or the releases list that names the
    /// bases can't be used, and this is why.
    Refused(String),
    /// No download host has answered with the releases list yet, so no base is known: why it
    /// could not be fetched, once that was tried.
    Unreachable(Option<String>),
}

/// Why a file couldn't be read from a base.
#[derive(Debug, PartialEq, Eq)]
enum Unread {
    /// No connection; why the releases list could not be fetched, when it is what was needed.
    Offline(Option<String>),
    /// Any other failure, said.
    Failed(String),
}

impl Source {
    /// An `http://` or `https://` value is a URL (`<url>/<tag>/<file>`); any other value a
    /// folder; nothing, or an empty value, `listed`.
    fn parse(value: Option<std::ffi::OsString>, listed: Self) -> Self {
        let Some(value) = value.filter(|value| !value.is_empty()) else {
            return listed;
        };
        match value.to_str() {
            Some(text) if text.starts_with("https://") || text.starts_with("http://") => {
                Self::Url(format!("{}/{{tag}}/{{file}}", text.trim_end_matches('/')))
            }
            _ => Self::Folder(PathBuf::from(value)),
        }
    }

    /// The bases the releases list in `lists` names. Without a usable list there is nowhere to
    /// ask, which says nothing about whether a build has an SDK (#26794).
    fn of_lists(lists: &Result<crate::dist::Snapshot, String>) -> Self {
        // What became of another list says nothing about this one.
        let of_releases = |(kind, _): &&(horizon_release_sign::dist::Kind, String)| {
            *kind == horizon_release_sign::dist::Kind::Releases
        };
        match lists {
            Err(why) => Self::Refused(why.clone()),
            Ok(snapshot) => match snapshot.releases() {
                Ok(releases) => Self::Listed(releases.bases.clone()),
                Err(_)
                    if snapshot.releases.is_none()
                        && !snapshot.refused.iter().any(|r| of_releases(&r)) =>
                {
                    // The main address is asked first. One that answered with an error was
                    // reached: that is why.
                    match snapshot.failed.iter().find(of_releases) {
                        Some((_, why)) if why.contains(" answered ") => Self::Refused(why.clone()),
                        failed => Self::Unreachable(failed.map(|(_, why)| why.clone())),
                    }
                }
                Err(why) => Self::Refused(why),
            },
        }
    }

    /// The file `name` of the release `tag`, open; `Ok(None)` when no base here has it. `tag`
    /// and `name` are plain names: a tag this module makes, and a name `sdk.json` lists
    /// (`Asset::parts_of` accepts only plain ones).
    fn open(&self, tag: &str, name: &str) -> Result<Option<Box<dyn Read>>, Unread> {
        use crate::download_retry::Failure;
        let opened = |got: Result<Option<ureq::Response>, Failure>| {
            got.map(|r| r.map(|r| Box::new(r.into_reader()) as Box<dyn Read>))
                .map_err(|why| match why {
                    Failure::Offline(_) => Unread::Offline(None),
                    other => Unread::Failed(other.into()),
                })
        };
        match self {
            Self::Listed(bases) => {
                let mut failed = None;
                for base in bases {
                    let url = horizon_release_sign::dist::fill(base, tag, name);
                    match opened(crate::dist::open(&url)) {
                        Ok(Some(body)) => return Ok(Some(body)),
                        Ok(None) => {}
                        Err(why) => failed = Some(why),
                    }
                }
                failed.map_or(Ok(None), Err)
            }
            Self::Url(template) => opened(crate::backend::get_unless_missing(
                &horizon_release_sign::dist::fill(template, tag, name),
            )),
            Self::Refused(why) => Err(Unread::Failed(why.clone())),
            Self::Unreachable(why) => Err(Unread::Offline(why.clone())),
            Self::Folder(folder) => {
                let path = folder.join(tag).join(name);
                match fs::File::open(&path) {
                    Ok(file) => Ok(Some(Box::new(file))),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(error) => Err(Unread::Failed(format!("{}: {error}", path.display()))),
                }
            }
        }
    }

    /// A small file whole: at most `limit` bytes; a longer one is refused, never cut.
    fn small(&self, tag: &str, name: &str, limit: u64) -> Result<Option<Vec<u8>>, Unread> {
        let Some(body) = self.open(tag, name)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        body.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| Unread::Failed(format!("{name}: {error}")))?;
        if bytes.len() as u64 > limit {
            return Err(Unread::Failed(trf(
                "{name} is larger than {size}",
                &[("name", name), ("size", &megabytes(limit))],
            )));
        }
        Ok(Some(bytes))
    }
}

impl Base {
    /// A folder base for tests: no list pins, no keys, so nothing downloads on its word beyond
    /// the folder itself.
    #[cfg(test)]
    pub(super) fn test_base(dir: PathBuf) -> Base {
        Base {
            from: Source::Folder(dir),
            keys: Vec::new(),
            kept_keys: Vec::new(),
            listed: Vec::new(),
        }
    }

    /// Each place a file is asked from, in order: one list base at a time.
    fn each(&self) -> Vec<Source> {
        match &self.from {
            Source::Listed(bases) => bases
                .iter()
                .map(|b| Source::Listed(vec![b.clone()]))
                .collect(),
            other => vec![other.clone()],
        }
    }

    /// The current list's entry for `tag`.
    fn listed_tag(&self, tag: &str) -> Option<&horizon_release_sign::dist::Tag> {
        self.listed.iter().find(|t| t.tag == tag)
    }

    /// The pin the current list gives the file `name` of `tag`.
    fn pin(&self, tag: &str, name: &str) -> Option<&horizon_release_sign::dist::File> {
        self.listed_tag(tag)?.file(name)
    }

    /// The small files `names` of `tag` (each at most `limit` bytes; None where a place has no
    /// such file), read from one place at a time until `check` accepts what one served. A place
    /// without the first name is passed over; `Ok(None)` when none has it, else the last refusal.
    fn small_set<T>(
        &self,
        tag: &str,
        names: &[&str],
        limit: u64,
        check: impl Fn(Vec<Option<Vec<u8>>>) -> Result<T, Refusal>,
        unread: impl Fn(Unread) -> Refusal,
    ) -> Result<Option<T>, Refusal> {
        let mut failed = None;
        for one in self.each() {
            let files: Result<Vec<_>, Unread> = names
                .iter()
                .map(|name| one.small(tag, name, limit))
                .collect();
            match files.map_err(&unread).and_then(|files| match files[0] {
                None => Ok(None),
                Some(_) => check(files).map(Some),
            }) {
                Ok(Some(found)) => return Ok(Some(found)),
                Ok(None) => {}
                Err(refusal) => failed = Some(refusal),
            }
        }
        failed.map_or(Ok(None), Err)
    }

    /// Where the base keeps the release `tag`'s file `name` on this computer, when it does.
    fn local(&self, tag: &str, name: &str) -> Option<PathBuf> {
        match &self.from {
            Source::Folder(folder) => Some(folder.join(tag).join(name)),
            _ => None,
        }
    }
}

/// The base SDKs are read from in this operation: [`BASE_VAR`], else the bases the current
/// releases list names; vouched for by that list's pins and the current release keys (and, in a
/// debug build, `HORIZON_SDK_TRUSTED_KEY`'s). Without a current list only those keys vouch, for
/// what is kept already; with records that can't be read, nothing does.
pub(super) fn reader() -> Base {
    let lists = super::lists();
    let snapshot = lists.as_ref().as_ref().ok();
    let releases = snapshot.and_then(|s| s.releases().ok());
    let from = Source::parse(std::env::var_os(BASE_VAR), Source::of_lists(&lists));
    Base {
        // An invalid `HORIZON_DIST` sends nothing, not even to an SDK address of its own.
        from: match crate::dist::built_in_bases() {
            Err(why) if !matches!(from, Source::Folder(_)) => Source::Refused(why),
            _ => from,
        },
        keys: keys_from(snapshot.filter(|s| s.releases().is_ok())),
        kept_keys: keys_from(snapshot),
        listed: releases.map(|r| r.tags.clone()).unwrap_or_default(),
    }
}

/// The keys an SDK's checksums must be signed by: `snapshot`'s roles' `releases` keys, plus the
/// debug build's extra key.
fn keys_from(snapshot: Option<&crate::dist::Snapshot>) -> Vec<PublicKey> {
    let built_in = horizon_release_sign::trusted_keys_for(crate::backend::REPO);
    let mut keys = snapshot
        .map(|s| s.roles.releases.clone())
        .unwrap_or_default();
    keys.extend(
        horizon_release_sign::sdk_keys_for(crate::backend::REPO)
            .into_iter()
            .filter(|k| !built_in.contains(k)),
    );
    keys
}

/// The SDK release's tag for `commit`: what its checksums are signed for.
fn tag(commit: &str) -> String {
    format!("sdk-{commit}")
}

/// The launcher's SDK folder: `<build dir>/native/sdk`.
fn root() -> PathBuf {
    super::root().join("sdk")
}

/// A name part no other writer uses: this launcher's route checks run beside its build, which
/// may fetch the same SDK files at once, without the build lease (#19294).
fn unique() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{}-{next}", std::process::id())
}

/// Write `bytes` to `path` whole or not at all: beside it first, then renamed into place.
fn write_whole(path: &Path, bytes: &[u8]) -> Result<(), Refusal> {
    let cache = |error: std::io::Error| Refusal::Cache(format!("{}: {error}", path.display()));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(cache)?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}.new", unique()));
    let temporary = PathBuf::from(temporary);
    let written = fs::write(&temporary, bytes).and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written.map_err(cache)
}

fn sha256(bytes: &[u8]) -> String {
    horizon_release_sign::sha256_hex(bytes)
}

/// One build's verified index.
#[derive(Clone, Debug)]
pub(super) struct Sdk {
    pub(super) index: Index,
    /// The SHA-256 of `sdk.json` as signed: what a stamp names.
    sha256: String,
    /// `sdk/<build id>/`.
    dir: PathBuf,
    /// Whether the current list or roles vouch for it now ([`vouched`]): only then may it name
    /// anything to download.
    vouched: bool,
}

impl Sdk {
    #[cfg(test)]
    pub(super) fn test_sdk(index: Index, dir: PathBuf) -> Self {
        Self {
            index,
            sha256: "test-index".to_owned(),
            dir,
            vouched: true,
        }
    }

    pub(super) fn commit(&self) -> &str {
        &self.index.build.commit
    }

    /// The signed index's SHA-256: what slice stamps name, and what a build
    /// key must not reuse across.
    pub(super) fn sha256(&self) -> &str {
        &self.sha256
    }

    /// The build as people read it.
    pub(super) fn shown(&self) -> String {
        self.build_label().0
    }

    fn build_label(&self) -> (String, Option<&str>) {
        build_label(self.commit(), self.index.build.nightly.as_deref())
    }
}

/// The verified index of build `commit`: the one kept when there is one (used offline as it is,
/// [`vouched`] for before it names a download), else fetched afresh ([`fetched`]).
pub(super) fn index(base: &Base, commit: &str) -> Result<Sdk, Refusal> {
    index_in(&root(), base, commit)
}

fn index_in(root: &Path, base: &Base, commit: &str) -> Result<Sdk, Refusal> {
    index_in_for(root, base, commit, IndexUse::Build)
}

/// Limit distinct historical SDK requests to an online source, including misses.
const MAX_HISTORY: usize = 8;

#[derive(Default)]
struct HistoryReads {
    checked: BTreeMap<String, Option<mod_surface::Surface>>,
    uncached: usize,
}

/// Shared by all native comparisons within one operation. A fresh operation can retry evidence
/// that was unavailable, or recheck it against a newly published SDK and current trust records.
#[derive(Clone, Default)]
pub(crate) struct History {
    reads: Rc<RefCell<HistoryReads>>,
    #[cfg(test)]
    test_cache: Option<PathBuf>,
}

impl History {
    #[cfg(test)]
    pub(crate) fn test_at(cache: PathBuf) -> Self {
        Self {
            test_cache: Some(cache),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn test_source_requests(&self) -> usize {
        self.reads.borrow().uncached
    }

    fn cache_root(&self) -> PathBuf {
        #[cfg(test)]
        if let Some(dir) = &self.test_cache {
            return dir.clone();
        }
        root()
    }

    pub(super) fn read(
        &self,
        base: &Base,
        commit: &str,
        stop: &dyn Fn() -> Result<(), String>,
    ) -> Result<Option<mod_surface::Surface>, Refusal> {
        stop().map_err(|_| Refusal::Cancelled)?;
        let mut reads = self.reads.borrow_mut();
        if let Some(surface) = reads.checked.get(commit) {
            return Ok(surface.clone());
        }
        let online = matches!(&base.from, Source::Listed(_) | Source::Url(_));
        let mut charged = false;
        let mut deferred = false;
        let mut allow_request = || {
            if online && !charged {
                if reads.uncached >= MAX_HISTORY {
                    deferred = true;
                    return false;
                }
                reads.uncached += 1;
                charged = true;
            }
            true
        };
        // Historical API evidence needs the verified index and surface, without a compiler.
        let source = index_in_for_with_request(
            &self.cache_root(),
            base,
            commit,
            IndexUse::Surface,
            &mut allow_request,
        );
        let original = match source {
            Ok(source) if source.vouched => {
                surface_with_request(&source, base, &mut allow_request).map(Some)
            }
            Ok(_) => Ok(None),
            Err(why) => Err(why),
        };
        stop().map_err(|_| Refusal::Cancelled)?;
        let original = match original {
            Ok(surface) => surface,
            Err(Refusal::Cancelled) => return Err(Refusal::Cancelled),
            Err(_) => None,
        };
        if !deferred {
            reads.checked.insert(commit.to_owned(), original.clone());
        }
        Ok(original)
    }
}

#[derive(Clone, Copy)]
enum IndexUse {
    Build,
    Surface,
}

fn index_in_for(root: &Path, base: &Base, commit: &str, purpose: IndexUse) -> Result<Sdk, Refusal> {
    index_in_for_with_request(root, base, commit, purpose, || true)
}

/// Read and authenticate the kept index first. Only a missing or superseded index requests I/O
/// from the release source.
fn index_in_for_with_request(
    root: &Path,
    base: &Base,
    commit: &str,
    purpose: IndexUse,
    allow_request: impl FnOnce() -> bool,
) -> Result<Sdk, Refusal> {
    let build = shown(commit, None);
    if !super::is_revision(commit) {
        return Err(Refusal::Refused {
            build,
            why: trf("{commit} is not a build id", &[("commit", commit)]),
        });
    }
    let dir = root.join(commit);
    crate::native_cache::checked_tree(&crate::backend::build_dir(), &dir)
        .map_err(|error| Refusal::Cache(super::cache_error(error)))?;
    if let Ok(bytes) = fs::read(dir.join(INDEX)) {
        // Written only once verified: read as the same checks would, without the signature.
        if let Ok(mut sdk) = checked(&bytes, commit, dir.clone(), purpose) {
            sdk.vouched = vouched(base, &base.kept_keys, commit, &dir, &bytes);
            // The current list pins a different index than the one kept (a
            // republished SDK for this commit): fetch the pinned one fresh
            // instead of judging/building against the superseded index, whose
            // SHA a build key would then reuse. Offline (the fetch fails) the
            // kept index stands, as it did: the slice paths still refuse
            // anything today's pin does not agree with.
            if !sdk.vouched && base.pin(&tag(commit), INDEX).is_some() && allow_request() {
                if let Ok(fresh) = fetched(base, commit, dir.clone(), purpose) {
                    return Ok(fresh);
                }
            }
            return Ok(sdk);
        }
    }
    if allow_request() {
        fetched(base, commit, dir, purpose)
    } else {
        Err(Refusal::NoSdk { build })
    }
}

/// Whether today's list or roles vouch for the index `bytes` kept in `dir`: the list's pin when
/// it names the SDK, else the `SHA256SUMS` and signature kept beside it, signed for
/// `sdk-<commit>` by the current release keys.
/// Whether the list's pin, or `keys`, vouch for the index `bytes` kept in `dir`.
fn vouched(base: &Base, keys: &[PublicKey], commit: &str, dir: &Path, bytes: &[u8]) -> bool {
    if let Some(pin) = base.pin(&tag(commit), INDEX) {
        return pinned(bytes, pin).is_ok();
    }
    let read = |name: &str| fs::read(dir.join(name)).ok();
    let signature = read(SIGNATURE).map(|b| String::from_utf8_lossy(&b).into_owned());
    horizon_release_sign::sdk_digest(
        commit,
        INDEX,
        read(SUMS).as_deref(),
        signature.as_deref(),
        keys,
    )
    .is_ok_and(|signed| signed == sha256(bytes))
}

/// `sdk`, before a cache miss downloads new bytes on its word: like any new download, that needs a
/// current list, so its index must be at that list's pin or signed by the list-gated keys. Today's
/// roles alone vouch only for what is kept already.
fn downloadable(sdk: &Sdk, base: &Base) -> Result<(), Refusal> {
    let bytes = fs::read(sdk.dir.join(INDEX)).unwrap_or_default();
    if sha256(&bytes) == sdk.sha256 && vouched(base, &base.keys, sdk.commit(), &sdk.dir, &bytes) {
        return Ok(());
    }
    Err(Refusal::Refused {
        build: sdk.shown(),
        why: tr(
            "Horizon's releases list isn't current, so nothing new is downloaded: connect to \
                 the internet and start the build again",
        )
        .into(),
    })
}

/// Build `commit`'s index fetched afresh and kept in `dir`: at the list's pin when the list names
/// its SDK, else signed for exactly `sdk-<build id>` by the current release keys (neither a game
/// release's sums nor another build's SDK pass for it), with that proof kept beside it.
fn fetched(base: &Base, commit: &str, dir: PathBuf, purpose: IndexUse) -> Result<Sdk, Refusal> {
    let build = shown(commit, None);
    let tag = tag(commit);
    let unread = |unread| unread_as(unread, &build);
    let unsigned = |why: String| Refusal::Unsigned {
        build: build.clone(),
        why,
    };
    let pin = base.pin(&tag, INDEX);
    let names: &[&str] = match pin {
        Some(_) => &[INDEX],
        None => &[INDEX, SUMS, SIGNATURE],
    };
    // The index first: a build without one has no SDK, whatever else its release holds.
    let files = base
        .small_set(
            &tag,
            names,
            SMALL,
            |files| {
                let bytes = files[0].as_deref().unwrap_or_default();
                match pin {
                    Some(pin) => pinned(bytes, pin).map_err(unsigned)?,
                    None => {
                        let signature = files[2].as_deref().map(String::from_utf8_lossy);
                        let signed = horizon_release_sign::sdk_digest(
                            commit,
                            INDEX,
                            files[1].as_deref(),
                            signature.as_deref(),
                            &base.keys,
                        )
                        .map_err(unsigned)?;
                        horizon_release_sign::check(INDEX, &signed, &sha256(bytes))
                            .map_err(unsigned)?;
                    }
                }
                Ok(files)
            },
            unread,
        )?
        .ok_or_else(|| Refusal::NoSdk {
            build: build.clone(),
        })?;
    let bytes = files[0].as_deref().unwrap_or_default();
    let mut sdk = checked(bytes, commit, dir.clone(), purpose)?;
    for (name, proof) in names.iter().zip(&files).skip(1) {
        write_whole(&dir.join(name), proof.as_deref().unwrap_or_default())?;
    }
    write_whole(&dir.join(INDEX), bytes)?;
    sdk.vouched = true;
    Ok(sdk)
}

/// Whether `bytes` are exactly the file `pin` names.
fn pinned(bytes: &[u8], pin: &horizon_release_sign::dist::File) -> Result<(), String> {
    match bytes.len() as u64 == pin.size && sha256(bytes) == pin.sha256 {
        true => Ok(()),
        false => Err(trf(
            "{name} is not the file Horizon's releases list pins",
            &[("name", &pin.name)],
        )),
    }
}

/// The index's entry for the file `name` of `sdk`, which must be the list's pin where the list
/// pins that file.
fn agrees(sdk: &Sdk, base: &Base, name: &str) -> Result<(), Refusal> {
    let refused = |why: String| Refusal::Refused {
        build: sdk.shown(),
        why,
    };
    let asset = sdk.index.asset(name).map_err(|r| newer(sdk, r))?;
    match base.pin(&tag(sdk.commit()), name) {
        Some(pin) if pin.sha256 != asset.sha256 || pin.size != asset.size => Err(refused(trf(
            "{name} is not the file Horizon's releases list pins",
            &[("name", name)],
        ))),
        _ => Ok(()),
    }
}

/// `sdk`'s file `name` as today's list pins it ([`agrees`]), on an index it or today's roles
/// vouch for ([`vouch`]).
fn trusted(sdk: &Sdk, base: &Base, name: &str) -> Result<(), Refusal> {
    agrees(sdk, base, name)?;
    vouch(sdk, base)
}

/// An SDK refusal that means the SDK is newer than this launcher reads: it lists a kind or a
/// codec this launcher does not know. The build is newer, so updating the launcher is the way on.
fn newer(sdk: &Sdk, refusal: sdk::Refusal) -> Refusal {
    let (build, what) = match refusal {
        sdk::Refusal::Kind { asset, kind } => (
            sdk.shown(),
            trf(
                "unknown asset kind {kind}",
                &[("kind", &format!("{asset}: {kind}"))],
            ),
        ),
        sdk::Refusal::Codec { asset, codec } => (
            sdk.shown(),
            trf(
                "unknown codec {codec}",
                &[("codec", &format!("{asset}: {codec}"))],
            ),
        ),
        other => {
            return Refusal::Refused {
                build: sdk.shown(),
                why: other.to_string(),
            };
        }
    };
    Refusal::UpdateLauncher { build, what }
}

/// `sdk`, before anything is downloaded on its word: a kept index today's list and roles no longer
/// vouch for is fetched again, and must be the same.
fn vouch(sdk: &Sdk, base: &Base) -> Result<(), Refusal> {
    if sdk.vouched
        || fetched(base, sdk.commit(), sdk.dir.clone(), IndexUse::Surface)?.sha256 == sdk.sha256
    {
        return Ok(());
    }
    Err(Refusal::Refused {
        build: sdk.shown(),
        why: tr("its SDK index changed since it was kept: start the build again").into(),
    })
}

/// `bytes` read as build `commit`'s index, requiring this launcher's toolchain for builds.
fn checked(bytes: &[u8], commit: &str, dir: PathBuf, purpose: IndexUse) -> Result<Sdk, Refusal> {
    let build = shown(commit, None);
    let index = Index::read(bytes, commit).map_err(|refusal| match refusal {
        sdk::Refusal::Schema(schema) => Refusal::UpdateLauncher {
            build: build.clone(),
            what: trf("SDK schema {schema}", &[("schema", &schema.to_string())]),
        },
        sdk::Refusal::PackageFormat(format) => Refusal::UpdateLauncher {
            build: build.clone(),
            what: trf(
                "package format {format}",
                &[("format", &format.to_string())],
            ),
        },
        sdk::Refusal::Kind { kind, .. } => Refusal::UpdateLauncher {
            build: build.clone(),
            what: trf("unknown asset kind {kind}", &[("kind", &kind)]),
        },
        sdk::Refusal::Codec { codec, .. } => Refusal::UpdateLauncher {
            build: build.clone(),
            what: trf("unknown codec {codec}", &[("codec", &codec)]),
        },
        other => Refusal::Refused {
            build: build.clone(),
            why: other.to_string(),
        },
    })?;
    if matches!(purpose, IndexUse::Build) {
        let build = shown(commit, index.build.nightly.as_deref());
        let rust = &index.toolchain.rust;
        match compare_versions(rust, rust_toolchain::VERSION) {
            Some(std::cmp::Ordering::Equal) => {}
            Some(std::cmp::Ordering::Greater) | None => {
                return Err(Refusal::UpdateLauncher {
                    build,
                    what: trf("Rust {rust}", &[("rust", rust)]),
                });
            }
            Some(std::cmp::Ordering::Less) => {
                return Err(Refusal::OlderRust {
                    build,
                    rust: rust.clone(),
                });
            }
        }
    }
    Ok(Sdk {
        index,
        sha256: sha256(bytes),
        dir,
        vouched: false,
    })
}

/// Two dotted version numbers (`1.95.0`) compared part by part; `None` when either is not one.
fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let parts = |text: &str| -> Option<Vec<u64>> {
        text.split('.').map(|part| part.parse().ok()).collect()
    };
    Some(parts(a)?.cmp(&parts(b)?))
}

/// The surface of `sdk`'s build: the kept copy while the index still lists exactly it, else
/// fetched from `base` and checked against the index, then kept. Small (under 1.5 MB) and kept, so a fit is told offline once a build was seen.
pub(super) fn surface(sdk: &Sdk, base: &Base) -> Result<mod_surface::Surface, Refusal> {
    surface_with_request(sdk, base, || true)
}

/// Read and verify the kept surface before asking the release source for another copy.
fn surface_with_request(
    sdk: &Sdk,
    base: &Base,
    allow_request: impl FnOnce() -> bool,
) -> Result<mod_surface::Surface, Refusal> {
    const NAME: &str = "surface.json";
    let build = sdk.shown();
    let refused = |why: String| Refusal::Refused {
        build: build.clone(),
        why,
    };
    let kept = sdk.dir.join(NAME);
    let listed = sdk.index.asset(NAME).map_err(|r| newer(sdk, r))?;
    trusted(sdk, base, NAME)?;
    let bytes = match fs::read(&kept) {
        // Kept only once verified; a size that changed since is fetched again.
        Ok(bytes) if sdk.index.verify(NAME, bytes.as_slice()).is_ok() => bytes,
        _ => {
            downloadable(sdk, base)?;
            if !allow_request() {
                return Err(Refusal::NoSdk { build });
            }
            let bytes = base
                .small_set(
                    &tag(sdk.commit()),
                    &[NAME],
                    listed.size,
                    |mut files| {
                        let bytes = files.remove(0).unwrap_or_default();
                        sdk.index
                            .verify(NAME, bytes.as_slice())
                            .map_err(|r| refused(r.to_string()))?;
                        Ok(bytes)
                    },
                    |unread| match unread {
                        Unread::Offline(why) => Refusal::Offline {
                            build: build.clone(),
                            bytes: Some(listed.size),
                            why,
                        },
                        Unread::Failed(why) => refused(why),
                    },
                )?
                .ok_or_else(|| refused(sdk::Refusal::Missing(vec![NAME.into()]).to_string()))?;
            write_whole(&kept, &bytes)?;
            bytes
        }
    };
    mod_surface::Surface::read(&bytes).map_err(|error| refused(error.to_string()))
}

/// The game-code fingerprints (`game:fn:*`, `game:loop:*`, `game:internal:*:*`) of `sdk`'s build,
/// loaded from its `build-data.tar.xz` archive, fetched and unpacked like any other SDK file
/// ([`fetch_into`], kept at `sdk.dir/build-data/`). When the SDK index does not list
/// `build-data.tar.xz`, returns an empty map so any declared game-code entry fails closed.
pub(super) fn game_fingerprints(
    sdk: &Sdk,
    base: &Base,
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<BTreeMap<String, String>, Refusal> {
    let name = horizon_platform::mod_package::build_data::ARCHIVE;
    match sdk.index.asset(name) {
        Ok(_) => {}
        Err(sdk::Refusal::Unlisted(_)) => return Ok(BTreeMap::new()),
        Err(why) => return Err(newer(sdk, why)),
    }
    let into = sdk.dir.join("build-data");
    let mut fetched = Fetched::default();
    fetch_into(sdk, base, name, &into, false, &mut fetched, &|_| {}, stop)?;
    horizon_platform::mod_package::build_data::game_fingerprints(&into).map_err(|why| {
        Refusal::Refused {
            build: sdk.shown(),
            why,
        }
    })
}

/// What a download reports as it goes: bytes done of the whole route's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Fetched {
    pub(super) done: u64,
    pub(super) total: u64,
}

/// The slices `route` needs of `sdk`'s build for this computer and `target`, each kept in its
/// own folder ([`Package`]): one whose stamp holds is used as it is; any other is fetched from
/// `base`, unpacked by [`sdk::unpack`] (which checks it against the index first) and stamped.
/// `lease` is the build lease: the slices and their stamps change only while it is held.
/// `progress` hears the bytes fetched of all that must be fetched, before and while. `stop` is
/// asked before each download, for each chunk and before each unpack: an error from it ends the
/// fetch as [`Refusal::Cancelled`], with no download kept.
pub(super) fn slices(
    _lease: &crate::native_cache::Cache,
    sdk: &Sdk,
    base: &Base,
    route: Route,
    target: Target,
    progress: &dyn Fn(Fetched),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<Package, Refusal> {
    let host = rust_toolchain::host().ok_or(Refusal::Host)?;
    let side = match target {
        Target::Client => Side::Client,
        Target::Server => Side::Server,
    };
    let prebuilt = super::root().join("prebuilt");
    let package = slices_in(
        &prebuilt,
        sdk,
        base,
        route,
        host.target,
        side,
        progress,
        stop,
    )?;
    crate::storage::mark_used(&prebuilt.join(unit(sdk.commit(), host.target, side)))
        .map_err(|error| Refusal::Cache(super::cache_error(error)))?;
    Ok(package)
}

/// The folder a build's slices for `triple` and `side` are kept in.
pub(super) fn unit(commit: &str, triple: &str, side: Side) -> String {
    match side {
        Side::Client => format!("{commit}-{triple}"),
        Side::Server => format!("{commit}-{triple}-server"),
    }
}

/// The Nightly SDK matrix (tools/ci/nightly.py, SDK_LEGS). A managed Rust
/// toolchain alone does not mean we ship slices for that host and side.
fn publishes_slices(triple: &str, side: Side) -> bool {
    match triple {
        "x86_64-unknown-linux-gnu" | rust_toolchain::WINDOWS_X64_TARGET => true,
        "aarch64-apple-darwin" | "x86_64-apple-darwin" => side == Side::Client,
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn slices_in(
    prebuilt: &Path,
    sdk: &Sdk,
    base: &Base,
    route: Route,
    triple: &str,
    side: Side,
    progress: &dyn Fn(Fetched),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<Package, Refusal> {
    let (build, unnamed_commit) = sdk.build_label();
    let refused = |why: String| Refusal::Refused {
        build: build.clone(),
        why,
    };
    let names = sdk
        .index
        .route_assets(route.inputs(), triple, side)
        .map_err(|reason| match reason {
            sdk::Refusal::Missing(_) if !publishes_slices(triple, side) => Refusal::Host,
            sdk::Refusal::Missing(archives) => {
                let archives = archives.join(", ");
                let why = if let Some(commit) = unnamed_commit {
                    trf(
                        "missing SDK assets for build {commit}: {archives}",
                        &[("commit", commit), ("archives", &archives)],
                    )
                } else {
                    trf("missing SDK assets: {archives}", &[("archives", &archives)])
                };
                refused(why)
            }
            other => newer(sdk, other),
        })?;
    let dir = prebuilt.join(unit(sdk.commit(), triple, side));
    let package = Package::at(&dir);
    let folder = |kind: Kind| match kind {
        Kind::Runtime => Ok(package.runtime.clone()),
        Kind::Api => Ok(package.api.clone()),
        Kind::Engine => Ok(package.engine.clone()),
        other => Err(refused(trf(
            "the route lists {kind}, which is not a slice",
            &[("kind", other.name())],
        ))),
    };
    let mut wanted = Vec::new();
    for name in &names {
        let kind = Asset::parts_of(name)
            .map(|(kind, ..)| kind)
            .ok_or_else(|| refused(sdk::Refusal::AssetName(name.clone()).to_string()))?;
        wanted.push((name.as_str(), folder(kind)?));
    }
    let mut fetched = Fetched::default();
    for (name, into) in &wanted {
        if !stamp_holds(sdk, name, into) {
            fetched.total += sdk.index.asset(name).map_err(|r| newer(sdk, r))?.size;
        }
    }
    progress(fetched);
    for (name, into) in &wanted {
        fetch_into(sdk, base, name, into, false, &mut fetched, progress, stop)?;
    }
    Ok(package)
}

/// What a stamp says: the index that listed the archive, the archive, and every file it
/// unpacked to with its size.
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq)]
struct Stamp {
    index: String,
    asset: String,
    files: BTreeMap<String, u64>,
}

fn stamp_path(into: &Path) -> PathBuf {
    let mut path = into.as_os_str().to_owned();
    path.push(STAMP_SUFFIX);
    PathBuf::from(path)
}

/// Every file under `dir`, `/`-separated relative to it, with its size; `None` when it can't
/// be read or holds anything but files and folders.
fn listing(dir: &Path) -> Option<BTreeMap<String, u64>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, u64>) -> Option<()> {
        for entry in fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let kind = entry.file_type().ok()?;
            let path = entry.path();
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if kind.is_file() {
                let relative = path.strip_prefix(root).ok()?;
                let name = relative
                    .components()
                    .map(|part| part.as_os_str().to_str())
                    .collect::<Option<Vec<_>>>()?
                    .join("/");
                out.insert(name, entry.metadata().ok()?.len());
            } else {
                return None;
            }
        }
        Some(())
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out)?;
    Some(out)
}

/// Whether `into` is `name` as `sdk`'s index lists it: its stamp names this index and this
/// archive, and the folder holds exactly the files the stamp lists, each at its size. No file is
/// hashed: the unpack checked the archive before the stamp was written.
fn stamp_holds(sdk: &Sdk, name: &str, into: &Path) -> bool {
    let Ok(text) = fs::read(stamp_path(into)) else {
        return false;
    };
    let Ok(stamp) = serde_json::from_slice::<Stamp>(&text) else {
        return false;
    };
    stamp.index == sdk.sha256 && stamp.asset == name && listing(into) == Some(stamp.files)
}

/// `name` unpacked at `into`: kept when its stamp holds; otherwise the archive is read from
/// `base` (downloaded beside `into` first when the base is not a folder), and, under
/// `<into>.fetch.lock`, what is there is removed, the archive unpacked and stamped. A route check
/// and a build may fetch the same folder at once (#19294): with `own_download` each downloads its
/// own copy; only one at a time changes the folder, and one stamped meanwhile is kept. `stop`
/// ends the wait for that turn (a build's Stop) with [`super::CANCELLED`].
#[allow(clippy::too_many_arguments)]
fn fetch_into(
    sdk: &Sdk,
    base: &Base,
    name: &str,
    into: &Path,
    own_download: bool,
    fetched: &mut Fetched,
    progress: &dyn Fn(Fetched),
    stop: &dyn Fn() -> Result<(), String>,
) -> Result<(), Refusal> {
    // No link or junction between the native root and the folder, before any I/O in it.
    let parent = into.parent().expect("a slice folder has a parent");
    crate::native_cache::checked_tree(&crate::backend::build_dir(), parent)
        .map_err(|error| Refusal::Cache(super::cache_error(error)))?;
    // A stamped slice too is used only while today's list and release keys still vouch for it.
    trusted(sdk, base, name)?;
    if stamp_holds(sdk, name, into) {
        if name == horizon_platform::mod_package::build_data::ARCHIVE
            && !sdk.dir.join(name).is_file()
        {
            keep_missing_build_data(sdk, base, name, into, own_download, stop);
        }
        return Ok(());
    }
    let stopped = || stop().is_err();
    if stopped() {
        return Err(Refusal::Cancelled);
    }
    let build = sdk.shown();
    let refused = |why: String| Refusal::Refused {
        build: build.clone(),
        why,
    };
    let size = sdk.index.asset(name).map_err(|r| newer(sdk, r))?.size;
    let stamp = stamp_path(into);
    let tag = tag(sdk.commit());
    let start = fetched.done;
    downloadable(sdk, base)?;
    let (archive, downloaded) = match base.local(&tag, name) {
        Some(path) => (path, None),
        None => {
            let file = match own_download {
                true => parent.join(format!("{name}.{}.download", unique())),
                false => parent.join(format!("{name}.download")),
            };
            let listed = sdk.index.asset(name).map_err(|r| newer(sdk, r))?;
            let total = fetched.total;
            // One place at a time: a wrong or short copy falls over to the next.
            let mut failed = None;
            for one in base.each() {
                let opened = one.open(&tag, name);
                // A request that failed while Stop was pending ends as the stop, not as its error.
                if !matches!(opened, Ok(Some(_))) && stopped() {
                    return Err(Refusal::Cancelled);
                }
                let body = match opened {
                    Ok(Some(body)) => body,
                    Ok(None) => continue,
                    Err(Unread::Offline(why)) => {
                        failed = Some(Refusal::Offline {
                            build: build.clone(),
                            bytes: Some(fetched.total.saturating_sub(fetched.done).max(size)),
                            why,
                        });
                        continue;
                    }
                    Err(Unread::Failed(why)) => {
                        failed = Some(refused(why));
                        continue;
                    }
                };
                let saved = crate::backend::save_checked_until(
                    crate::dist::AtMost::exactly(body, size, name),
                    size,
                    name,
                    &listed.sha256,
                    &file,
                    &|fraction: f32| {
                        // `save_checked` reports nine tenths for the bytes, the rest for its check.
                        let part = ((fraction / 0.9).min(1.0) * size as f32) as u64;
                        progress(Fetched {
                            done: start + part,
                            total,
                        });
                    },
                    stop,
                );
                match saved {
                    Ok(()) => {
                        failed = None;
                        break;
                    }
                    Err(_) if stopped() => return Err(Refusal::Cancelled),
                    Err(why) => failed = Some(refused(why)),
                }
            }
            match failed {
                Some(refusal) => return Err(refusal),
                None if !file.is_file() => {
                    return Err(refused(
                        sdk::Refusal::Missing(vec![name.into()]).to_string(),
                    ));
                }
                None => {}
            }
            (file.clone(), Some(file))
        }
    };
    // `sdk::unpack` can't be stopped part way: a stop that came during the download ends here.
    if stopped() {
        if let Some(file) = downloaded {
            let _ = fs::remove_file(file);
        }
        return Err(Refusal::Cancelled);
    }
    let made = in_place(
        sdk,
        name,
        &archive,
        downloaded.is_some(),
        into,
        &stamp,
        &stopped,
    );
    if let Some(file) = downloaded {
        let _ = fs::remove_file(file);
    }
    made.map_err(|refusal| match refusal {
        Made::Cache(error) => Refusal::Cache(format!("{}: {error}", into.display())),
        Made::Unpack(sdk::Refusal::Missing(_) | sdk::Refusal::Io(_)) if !archive.is_file() => {
            refused(sdk::Refusal::Missing(vec![name.into()]).to_string())
        }
        Made::Unpack(
            refusal @ (sdk::Refusal::Busy(_)
            | sdk::Refusal::NoLocks(_)
            | sdk::Refusal::Rename { .. }),
        ) => Refusal::Cache(refusal.to_string()),
        Made::Unpack(other) => refused(other.to_string()),
        Made::Refused(refusal) => refusal,
    })?;
    fetched.done = start + size;
    progress(*fetched);
    Ok(())
}

/// Why [`in_place`] did not make its folder.
enum Made {
    Cache(std::io::Error),
    Unpack(sdk::Refusal),
    Refused(Refusal),
}

/// The local half of [`fetch_into`], under `<into>.fetch.lock`: `archive` unpacked at `into` and
/// stamped, unless another fetch stamped it while this one downloaded.
fn in_place(
    sdk: &Sdk,
    name: &str,
    archive: &Path,
    downloaded: bool,
    into: &Path,
    stamp: &Path,
    stop: &dyn Fn() -> bool,
) -> Result<(), Made> {
    let mut path = into.as_os_str().to_owned();
    path.push(".fetch.lock");
    let cache = |error| Made::Refused(Refusal::Cache(super::cache_error(error)));
    let Some(_lock) = crate::native_cache::waited(&PathBuf::from(path), stop).map_err(cache)?
    else {
        return Err(Made::Refused(Refusal::Cancelled));
    };
    if stamp_holds(sdk, name, into) {
        if name == horizon_platform::mod_package::build_data::ARCHIVE
            && !sdk.dir.join(name).is_file()
            && (downloaded || archive_matches_index(sdk, name, archive))
        {
            keep_build_data_archive(sdk, name, archive, downloaded);
        }
        return Ok(());
    }
    match fs::remove_file(stamp) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Made::Cache(error)),
    }
    match fs::symlink_metadata(into) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(into).map_err(Made::Cache)?,
        Ok(_) => fs::remove_file(into).map_err(Made::Cache)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Made::Cache(error)),
    }
    sdk::unpack(&sdk.index, name, archive, into, UNPACKED_LIMIT).map_err(Made::Unpack)?;
    // Keep only this signed input for offline registry checks. Never use an existing
    // writable extraction as evidence of game-code compatibility. A missing copy merely
    // leaves those checks undecided; it must not prevent the player's build.
    if name == horizon_platform::mod_package::build_data::ARCHIVE {
        keep_build_data_archive(sdk, name, archive, downloaded);
    }
    let files = listing(into).ok_or_else(|| {
        Made::Refused(Refusal::Cache(trf(
            "{folder} holds something other than files and folders",
            &[("folder", &into.display().to_string())],
        )))
    })?;
    let stamp_text = serde_json::to_vec(&Stamp {
        index: sdk.sha256.clone(),
        asset: name.to_owned(),
        files,
    })
    .expect("a stamp serializes");
    write_whole(stamp, &stamp_text).map_err(Made::Refused)
}

fn archive_matches_index(sdk: &Sdk, name: &str, archive: &Path) -> bool {
    let Ok(listed) = sdk.index.asset(name) else {
        return false;
    };
    fs::metadata(archive).is_ok_and(|meta| meta.len() == listed.size)
        && fs::read(archive)
            .is_ok_and(|bytes| bytes.len() as u64 == listed.size && sha256(&bytes) == listed.sha256)
}

fn keep_build_data_archive(sdk: &Sdk, name: &str, archive: &Path, downloaded: bool) {
    let keep = || -> std::io::Result<()> {
        if downloaded {
            return fs::rename(archive, sdk.dir.join(name));
        }
        // A local SDK mirror owns its files.
        let mut kept = tempfile::NamedTempFile::new_in(&sdk.dir)?;
        std::io::copy(&mut fs::File::open(archive)?, &mut kept)?;
        kept.persist(sdk.dir.join(name))?;
        Ok(())
    };
    if let Err(error) = keep() {
        eprintln!("Could not keep {name} for mod compatibility checks: {error}");
    }
}

/// Best-effort backfill of `build-data.tar.xz` when the unpacked slice was already stamped by an
/// older launcher that did not retain the archive. Any failure is ignored so an existing stamped
/// slice keeps working offline.
fn keep_missing_build_data(
    sdk: &Sdk,
    base: &Base,
    name: &str,
    into: &Path,
    own_download: bool,
    stop: &dyn Fn() -> Result<(), String>,
) {
    let Ok(listed) = sdk.index.asset(name) else {
        return;
    };
    if stop().is_err() || downloadable(sdk, base).is_err() {
        return;
    }
    let tag = tag(sdk.commit());
    if let Some(path) = base.local(&tag, name) {
        if archive_matches_index(sdk, name, &path) {
            keep_build_data_archive(sdk, name, &path, false);
        }
        return;
    }
    let parent = into.parent().expect("a slice folder has a parent");
    let file = match own_download {
        true => parent.join(format!("{name}.{}.download", unique())),
        false => parent.join(format!("{name}.download")),
    };
    for one in base.each() {
        let Ok(Some(body)) = one.open(&tag, name) else {
            if stop().is_err() {
                return;
            }
            continue;
        };
        let saved = crate::backend::save_checked_until(
            crate::dist::AtMost::exactly(body, listed.size, name),
            listed.size,
            name,
            &listed.sha256,
            &file,
            &|_| {},
            stop,
        );
        if saved.is_ok() {
            if stop().is_ok() && !sdk.dir.join(name).is_file() {
                keep_build_data_archive(sdk, name, &file, true);
            }
            if file.exists() {
                let _ = fs::remove_file(&file);
            }
            return;
        }
        let _ = fs::remove_file(&file);
        if stop().is_err() {
            return;
        }
    }
}

/// The build id the game release `version` was made from, as its copy of its SDK's index names
/// it (signed with the release): kept once read, so it is known offline after that. A Nightly
/// (`nightly-<date>-<commit>`) is read from its dated release, signed for its own version, and
/// its index must name a commit its version's starts; a release (`v…`) from its own.
pub(super) fn build_of(version: &str, base: &Base) -> Result<String, Refusal> {
    build_of_in(&root().join("versions"), version, base)
}

fn build_of_in(kept: &Path, version: &str, base: &Base) -> Result<String, Refusal> {
    let refused = |why: String| Refusal::Refused {
        build: version.to_owned(),
        why,
    };
    let plain = !version.is_empty()
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    if !plain {
        return Err(refused(trf(
            "{version} is not a game version",
            &[("version", version)],
        )));
    }
    // A build of a channel (a Nightly, or a snapshot installed by its tag) is read from its
    // channel only: the version's own prefix, checked whole, names it, never a release's title.
    let channel = horizon_release_sign::Channel::of(version)
        .filter(|channel| horizon_release_sign::is_build(*channel, version));
    // Kept with the index it was read from and its proof, and used only while today's list or
    // release keys still vouch for that index.
    let file = kept.join(version);
    let proof = kept.join(format!("{version}.proof"));
    if let Ok(text) = fs::read_to_string(&file) {
        let commit = text.trim();
        if super::is_revision(commit)
            && kept_proof(base, version, channel, &proof, commit).is_some()
        {
            return Ok(commit.to_owned());
        }
    }
    // A Nightly the lists offer is published under its full version, tried first. One published
    // before them is served as `nightly`, renamed `nightly-<date>` when the next one went out.
    // Its v2 signature binds the exact version, so whichever tag serves it, only that version's
    // index is accepted. A snapshot is served under its version alone. When rotation replaced an
    // earlier Nightly of the same date, its three signed metadata files stay under a tag named
    // for that exact version.
    let archive = format!("mod-index-{version}");
    let tags: Vec<String> = match (channel, horizon_release_sign::nightly_date(version)) {
        (Some(horizon_release_sign::Channel::Nightly), Some(date)) => vec![
            version.to_owned(),
            horizon_release_sign::NIGHTLY.to_owned(),
            format!("nightly-{date}"),
            archive.clone(),
        ],
        _ => vec![version.to_owned()],
    };
    let mut files = None;
    let mut last = Refusal::NoSdk {
        build: version.to_owned(),
    };
    // A version the list names is read at its pin, from its own tag, and nowhere else.
    if let Some(listed) = base.listed_tag(version) {
        let pin = listed.file(INDEX).ok_or_else(|| Refusal::NoSdk {
            build: version.to_owned(),
        })?;
        let found = base.small_set(
            version,
            &[INDEX],
            pin.size,
            |mut files| {
                let found = files.remove(0).unwrap_or_default();
                pinned(&found, pin).map_err(|why| Refusal::Unsigned {
                    build: version.to_owned(),
                    why,
                })?;
                Ok(found)
            },
            |unread| unread_as(unread, version),
        )?;
        let missing = || refused(sdk::Refusal::Missing(vec![INDEX.into()]).to_string());
        files = Some(vec![(INDEX, found.ok_or_else(missing)?)]);
    }
    for tag in tags.iter().filter(|_| files.is_none()) {
        match signed_game_index(base, tag, version, channel) {
            Ok(found) => {
                files = Some(found);
                break;
            }
            // Offline is offline whichever tag: no use trying the next.
            Err(refusal @ Refusal::Offline { .. }) => return Err(refusal),
            // Most builds have no archive. Keep the dated release's reason in that case.
            Err(Refusal::NoSdk { .. }) if tag == &archive => {}
            Err(refusal) => last = refusal,
        }
    }
    let Some(files) = files else {
        return Err(last);
    };
    let build = Index::build_of(&files[0].1).map_err(|refusal| match refusal {
        sdk::Refusal::Schema(schema) => Refusal::UpdateLauncher {
            build: version.to_owned(),
            what: trf("SDK schema {schema}", &[("schema", &schema.to_string())]),
        },
        other => refused(other.to_string()),
    })?;
    let commit = build.commit;
    let named = version.rsplit('-').next().unwrap_or_default();
    if !super::is_revision(&commit) || (channel.is_some() && !commit.starts_with(named)) {
        return Err(refused(trf(
            "its index names build {commit}, not {version}'s",
            &[("commit", &commit), ("version", version)],
        )));
    }
    let _ = fs::remove_dir_all(&proof);
    for (name, bytes) in &files {
        write_whole(&proof.join(name), bytes)?;
    }
    write_whole(&file, commit.as_bytes())?;
    Ok(commit)
}

/// The index kept in `proof` when it names `commit` and is still vouched for: at the current
/// list's pin when the list names `version`, else signed for it by today's release keys.
fn kept_proof(
    base: &Base,
    version: &str,
    channel: Option<horizon_release_sign::Channel>,
    proof: &Path,
    commit: &str,
) -> Option<Vec<u8>> {
    let read = |name: &str| fs::read(proof.join(name)).ok();
    let bytes = read(INDEX)?;
    if Index::build_of(&bytes).ok()?.commit != commit {
        return None;
    }
    if let Some(listed) = base.listed_tag(version) {
        pinned(&bytes, listed.file(INDEX)?).ok()?;
        return Some(bytes);
    }
    let sums = read(SUMS);
    let signature = read(signature_of(channel)).map(|b| String::from_utf8_lossy(&b).into_owned());
    let (sums, signature) = (sums.as_deref(), signature.as_deref());
    match channel {
        Some(channel) => horizon_release_sign::build_digest(
            channel,
            version,
            INDEX,
            sums,
            signature,
            &base.kept_keys,
        ),
        None => {
            horizon_release_sign::signed_digest(version, INDEX, sums, signature, &base.kept_keys)
        }
    }
    .is_ok_and(|signed| signed == sha256(&bytes))
    .then_some(bytes)
}

mod local_fit;
mod patches;
pub(crate) use local_fit::LocalFit;
pub(super) use patches::{PatchError, Patches};

/// The signature a game build's sums carry: a channel's binds the exact version.
fn signature_of(channel: Option<horizon_release_sign::Channel>) -> &'static str {
    match channel {
        Some(_) => SIGNATURE_V2,
        None => SIGNATURE,
    }
}

/// The game release `tag`'s copy of its SDK index, checked against the release's signed sums:
/// for a build of `channel` (a Nightly or a snapshot), signed for exactly `version` on that
/// channel (`SHA256SUMS.v2.sig`); for a release, for `tag`.
fn signed_game_index(
    base: &Base,
    tag: &str,
    version: &str,
    channel: Option<horizon_release_sign::Channel>,
) -> Result<Vec<(&'static str, Vec<u8>)>, Refusal> {
    let unsigned = |why: String| Refusal::Unsigned {
        build: version.to_owned(),
        why,
    };
    let signature_name = signature_of(channel);
    base.small_set(
        tag,
        &[INDEX, SUMS, signature_name],
        SMALL,
        |mut files| {
            let bytes = files.remove(0).unwrap_or_default();
            let signature = files[1].as_deref().map(String::from_utf8_lossy);
            let (sums, signature) = (files[0].as_deref(), signature.as_deref());
            let signed = match channel {
                Some(channel) => horizon_release_sign::build_digest(
                    channel, version, INDEX, sums, signature, &base.keys,
                ),
                None => {
                    horizon_release_sign::signed_digest(tag, INDEX, sums, signature, &base.keys)
                }
            }
            .map_err(unsigned)?;
            horizon_release_sign::check(INDEX, &signed, &sha256(&bytes)).map_err(unsigned)?;
            let proof = [&files[0], &files[1]].map(|f| f.clone().unwrap_or_default());
            let [sums, signature] = proof;
            Ok(vec![
                (INDEX, bytes),
                (SUMS, sums),
                (signature_name, signature),
            ])
        },
        |unread| unread_as(unread, version),
    )?
    .ok_or_else(|| Refusal::NoSdk {
        build: version.to_owned(),
    })
}

/// A read that failed, as the refusal for `build`.
fn unread_as(unread: Unread, build: &str) -> Refusal {
    match unread {
        Unread::Offline(why) => Refusal::Offline {
            build: build.to_owned(),
            bytes: None,
            why,
        },
        Unread::Failed(why) => Refusal::Refused {
            build: build.to_owned(),
            why,
        },
    }
}

#[cfg(test)]
#[path = "sdk_cache_tests.rs"]
mod tests;
