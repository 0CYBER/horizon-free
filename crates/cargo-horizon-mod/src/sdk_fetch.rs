//! The pinned SDK in a mod project's `.horizon/sdk/`: what `horizon-mod-api`'s path dependency
//! (`.horizon/sdk/api/crates/horizon-mod-api`) points at, fetched by every command that needs it
//! when it is missing or another build's. Only a verified release lands there: the release's
//! `SHA256SUMS` must carry Horizon's signature for the tag `sdk-<build id>`, `sdk.json` must be the
//! file those sums list and describe that build, and every other file must match `sdk.json`.
//! Releases come from the hosts Horizon's signed releases list names (docs/security.md, "Signed
//! lists"; before there is one, `horizon_addresses::DIST_BASES`), whose record is kept in
//! `<Horizon home>/cargo-horizon-mod/dist/`. A listed SDK is checked against the list's pins, any
//! other against its `SHA256SUMS` signed by the current roles' release keys, and a short sha or a
//! Nightly name is looked up in the list. `HORIZON_SDK_BASE` (a URL or a folder) replaces the hosts
//! for a mirror or offline use; the checks are the same, against the records already stored. Other builds (an update's target, a fit test's builds) are fetched the
//! same way into `.horizon/cache/<build id>/`, with their build data unpacked there when a command
//! reads it.
use horizon_mod_package::{
    Manifest, build_data,
    manifest::MANIFEST,
    sdk::{self, Index},
};
use horizon_release_sign::{
    Channel, PublicKey,
    dist::{self, Releases},
    dist_store::{self, Anchor},
};
use mod_surface::Surface;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The SDK's folder in a project.
pub(crate) const DIR: &str = ".horizon/sdk";
/// Other builds' folders in a project, one per build id.
pub(crate) const CACHE: &str = ".horizon/cache";
/// The start of the folder names in a build's folder its build data (`points.json`,
/// `internals.json`, …) is unpacked to: `build-data-<archive's SHA-256>`, or `build-data` from before.
pub(crate) const BUILD_DATA: &str = "build-data";
/// The file naming the build a folder holds, written last: a folder without it is not one.
const STAMP: &str = "build";
/// In the build data's folder, written before the folder is put in place: the sha256 of the
/// archive it came from.
const BUILD_DATA_STAMP: &str = ".archive.sha256";
const SURFACE: &str = "surface.json";
const API_SOURCE: &str = "api-source.tar.xz";
/// The most an unlisted `sdk.json`, or a Nightly's pointer to one, may be.
const SMALL: u64 = 16 << 20;
/// The most an unlisted release's `SHA256SUMS` or its signature may be.
const MAX_SUMS: u64 = 1 << 20;
/// The most the API source may unpack to.
const API_LIMIT: u64 = 512 << 20;
/// The most a compiled SDK slice (`runtime`, `api`, `engine`) may unpack to.
const SLICE_LIMIT: u64 = 8 << 30;
/// The most the build data may unpack to: its four files at the tool's bound for one.
const BUILD_DATA_LIMIT: u64 = 4 * crate::bounded::MAX_CATALOG;

/// Unpacked, verified prebuilt SDK slices for compiling and running a native mod.
#[derive(Debug, Clone)]
pub(crate) struct PrebuiltSdk {
    /// The Rust toolchain version required by the SDK (from `sdk.json`, if fetched from an index).
    pub(crate) rustc_version: Option<String>,
    pub(crate) runtime: PathBuf,
    pub(crate) api: PathBuf,
    pub(crate) engine: Option<PathBuf>,
}

/// Shared user-level cache directory for unpacked prebuilt SDK slices across projects.
pub(crate) fn prebuilt_cache_dir() -> PathBuf {
    crate::jar::default_jar_store().with_file_name("cargo-horizon-mod/prebuilt")
}

/// Fetch (or reuse from the user cache) the verified prebuilt SDK slices required by `route`
/// (`"api"` or `"engine"`) for `build` on `target` and `side`.
///
/// If `HORIZON_PREBUILT_SDK` (or `HORIZON_LAUNCHER_DEVELOPER_SDK`) is set, uses that local
/// prebuilt directory directly without network access.
pub(crate) fn ensure_slices(
    build: &str,
    route: &str,
    target: &str,
    side: sdk::Side,
) -> Result<PrebuiltSdk, String> {
    for var in ["HORIZON_PREBUILT_SDK", "HORIZON_LAUNCHER_DEVELOPER_SDK"] {
        if let Some(local) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            let root = PathBuf::from(local);
            return local_prebuilt(&root, route);
        }
    }
    let base = Base::from_env();
    let trust = Trust::read_for(&base, build)?;
    ensure_slices_from(
        &base,
        &trust,
        &prebuilt_cache_dir(),
        build,
        route,
        target,
        side,
    )
}

fn local_prebuilt(root: &Path, route: &str) -> Result<PrebuiltSdk, String> {
    if !root.is_dir() {
        return Err(format!(
            "local prebuilt SDK folder does not exist: {}",
            root.display()
        ));
    }
    let (runtime, api, engine) = if root.join("runtime").is_dir() && root.join("api").is_dir() {
        let eng = root.join("engine");
        (
            root.join("runtime"),
            root.join("api"),
            (route == "engine" || eng.is_dir()).then_some(eng),
        )
    } else {
        (
            root.to_path_buf(),
            root.to_path_buf(),
            (route == "engine").then(|| root.to_path_buf()),
        )
    };
    Ok(PrebuiltSdk {
        rustc_version: None,
        runtime,
        api,
        engine,
    })
}

pub(crate) fn ensure_slices_from(
    base: &Base,
    trust: &Trust,
    cache_root: &Path,
    build: &str,
    route: &str,
    target: &str,
    side: sdk::Side,
) -> Result<PrebuiltSdk, String> {
    let meta_dir = cache_root.join("meta").join(build);
    let (trust, index) = match kept(trust, build, &meta_dir, false) {
        Some((index, _surface)) => (Cow::Borrowed(trust), index),
        None => {
            let trust = trust.refreshed_if_missing(base, build)?;
            let index = if matches!(trust, Cow::Owned(_))
                && let Some((index, _surface)) = kept(&trust, build, &meta_dir, false)
            {
                index
            } else {
                fresh(base, &trust, build, &meta_dir, false)
                    .map_err(String::from)?
                    .0
            };
            (trust, index)
        }
    };
    let trust = trust.as_ref();
    let index_bytes = fs::read(meta_dir.join(sdk::INDEX))
        .map_err(|e| format!("{}: {e}", meta_dir.join(sdk::INDEX).display()))?;
    let suffix = if side == sdk::Side::Server {
        "-server"
    } else {
        ""
    };
    let unit = cache_root.join(format!("{build}-{target}{suffix}"));
    fs::create_dir_all(&unit).map_err(|e| format!("{}: {e}", unit.display()))?;
    let assets = index
        .route_assets(route, target, side)
        .map_err(|e| format!("sdk-{build}: {e}"))?;
    let listed = trust
        .list
        .as_ref()
        .and_then(|list| list.tag(&format!("sdk-{build}")));
    let hosts = base.hosts(trust);
    for asset_name in &assets {
        let (kind, _, _, _) = sdk::Asset::parts_of(asset_name)
            .ok_or_else(|| format!("sdk-{build}: unexpected slice name {asset_name}"))?;
        agrees(listed, &index, asset_name)?;
        let expected_sha = &index
            .asset(asset_name)
            .map_err(|e| format!("sdk-{build}: {e}"))?
            .sha256;
        let slice_name = kind.name();
        let slice_dir = unit.join(slice_name);
        let stamp_path = unit.join(format!("{slice_name}.stamp"));
        let already_ok = slice_dir.is_dir()
            && fs::read_to_string(&stamp_path)
                .ok()
                .is_some_and(|s| s.trim() == expected_sha);
        if already_ok {
            continue;
        }
        // New download: verify index is still authorized for fresh downloads.
        still_trusted(trust, false, build, &meta_dir, &index_bytes)?;
        if slice_dir.exists() {
            fs::remove_dir_all(&slice_dir).map_err(|e| format!("{}: {e}", slice_dir.display()))?;
        }
        let _ = fs::remove_file(&stamp_path);
        println!("Fetching SDK slice {asset_name}...");
        unpack(&hosts, &index, asset_name, &unit, slice_name, SLICE_LIMIT).map_err(String::from)?;
        fs::write(&stamp_path, expected_sha)
            .map_err(|e| format!("{}: {e}", stamp_path.display()))?;
    }
    Ok(PrebuiltSdk {
        rustc_version: Some(index.toolchain.rust),
        runtime: unit.join("runtime"),
        api: unit.join("api"),
        engine: (route == "engine").then(|| unit.join("engine")),
    })
}

/// Read the required Rust version from an already-fetched `.horizon/sdk/sdk.json`, if present.
pub(crate) fn cached_rustc_version(project: &Path) -> Option<String> {
    let bytes = fs::read(project.join(DIR).join(sdk::INDEX)).ok()?;
    let build = pin(project).ok()?;
    Index::read(&bytes, &build).ok().map(|i| i.toolchain.rust)
}

/// A fetched, verified SDK.
#[derive(Debug)]
pub(crate) struct PinnedSdk {
    /// Retain the checked inventory; never reopen a replaceable cache file for notes or pins.
    pub(crate) index: Index,
    /// The build id: the game's full commit sha.
    pub(crate) build: String,
    /// The form people read: `nightly-2026-11-13 (afe471c)`, or the short sha.
    pub(crate) name: String,
    pub(crate) dir: PathBuf,
    /// The build's surface export, `surface.json` in `dir`: named for diagnostics; the surface
    /// itself is read from `surface_bytes`, never reopened after verification.
    pub(crate) surface: PathBuf,
    /// The verified `surface.json` bytes retained from the fetch (or the kept entry's check),
    /// bounded by the size the signed index lists for it.
    pub(crate) surface_bytes: Vec<u8>,
    /// The surface parsed from `surface_bytes` on first use, and its parse error if it has one.
    pub(crate) surface_parsed: std::sync::OnceLock<Result<Surface, String>>,
}

/// The SDK the project at `project` pins, in its `.horizon/sdk/`, fetched first when the folder is
/// missing or holds another build. `missing` when every host answered it has no such SDK.
pub(crate) fn ensure_sdk(project: &Path) -> Result<PinnedSdk, Unread> {
    ensure_sdk_from(&Base::from_env(), project)
}

fn ensure_sdk_from(base: &Base, project: &Path) -> Result<PinnedSdk, Unread> {
    let build = pin(project)?;
    let dir = project.join(DIR);
    fetch_or_missing(base, &Trust::read_for(base, &build)?, &build, &dir, true)
}

/// The SDK the project at `project` pins, already prepared in its `.horizon/sdk/`: verified
/// against stored trust records without network requests or filesystem writes.
pub(crate) fn prepared_sdk(project: &Path) -> Result<PinnedSdk, String> {
    let base = Base::from_env();
    let trust = Trust::read_stored(&base)?;
    prepared_sdk_with(&trust, project)
}

pub(crate) fn prepared_sdk_with(trust: &Trust, project: &Path) -> Result<PinnedSdk, String> {
    let build = pin(project)?;
    let dir = project.join(DIR);
    let prepare = "Run `cargo horizon-mod check` or `cargo horizon-mod build` to prepare it.";
    for ancestor in [project.join(".horizon"), dir.clone()] {
        match fs::symlink_metadata(&ancestor) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "{} is a symbolic link, not a prepared SDK folder for build {build}. {prepare}",
                    ancestor.display()
                ));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(format!(
                    "{} is not a prepared SDK folder for build {build}. {prepare}",
                    ancestor.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!(
                    "no prepared SDK for build {build} in {}. {prepare}",
                    dir.display()
                ));
            }
            Err(e) => {
                return Err(format!("{}: {e}. {prepare}", ancestor.display()));
            }
        }
    }
    for name in [STAMP, sdk::INDEX, SURFACE] {
        let path = dir.join(name);
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_symlink()
        {
            return Err(format!(
                "{} is a symbolic link, not a prepared SDK file for build {build}. {prepare}",
                path.display()
            ));
        }
    }
    let (index, surface) = verify_kept(trust, &build, &dir, true).map_err(|why| {
        format!(
            "prepared SDK for build {build} in {} is not ready ({why}). {prepare}",
            dir.display()
        )
    })?;
    Ok(pinned(index, &dir, surface))
}

/// The game checkout the project at `project` builds against, when its `horizon-mod-api`
/// dependency is a path to `crates/horizon-mod-api` of a game workspace the project itself lies in
/// (the game's own wasm fixtures): such a project builds against that tree and fetches no SDK. A
/// project whose dependency points anywhere else, its own `.horizon/sdk/` included, gets `None`.
pub(crate) fn game_tree(project: &Path) -> Result<Option<PathBuf>, String> {
    let read = |path: &Path| -> Result<toml::Table, String> {
        fs::read_to_string(path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .parse()
            .map_err(|e| format!("{}: {e}", path.display()))
    };
    let cargo = read(&project.join("Cargo.toml"))?;
    let Some(dependency) = cargo
        .get("dependencies")
        .and_then(|d| d.get("horizon-mod-api"))
        .and_then(|d| d.get("path"))
        .and_then(toml::Value::as_str)
    else {
        return Ok(None);
    };
    let (Ok(dependency), Ok(project)) = (
        project.join(dependency).canonicalize(),
        project.canonicalize(),
    ) else {
        return Ok(None);
    };
    let Some(root) = dependency
        .ancestors()
        .nth(2)
        .filter(|root| dependency.ends_with("crates/horizon-mod-api") && project.starts_with(root))
    else {
        return Ok(None);
    };
    let member = read(&root.join("Cargo.toml"))?
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(toml::Value::as_array)
        .is_some_and(|members| {
            members
                .iter()
                .any(|m| m.as_str() == Some("crates/horizon-mod-api"))
        });
    Ok(member.then(|| root.to_path_buf()))
}

/// The build the project pins: a native mod's `[native] horizon`, any other code mod's
/// `[package.metadata.horizon] sdk` in `Cargo.toml`.
pub(crate) fn pin(project: &Path) -> Result<String, String> {
    let read = |name: &str| {
        let path = project.join(name);
        fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
    };
    let manifest = Manifest::parse(&read(MANIFEST)?)?;
    let build = match manifest.native {
        Some(native) => native.horizon,
        None => {
            let cargo: toml::Table = read("Cargo.toml")?
                .parse()
                .map_err(|e| format!("Cargo.toml: {e}"))?;
            cargo
                .get("package")
                .and_then(|p| p.get("metadata"))
                .and_then(|m| m.get("horizon"))
                .and_then(|h| h.get("sdk"))
                .and_then(toml::Value::as_str)
                .ok_or("Cargo.toml has no [package.metadata.horizon] sdk: the SDK build this mod is made for")?
                .to_owned()
        }
    };
    if !horizon_mod_package::manifest::revision(&build) {
        return Err(format!(
            "the pinned SDK build `{build}` is not a full commit sha (40 lowercase hex digits)"
        ));
    }
    Ok(build)
}

/// Pins the wasm mod at `project` to `build`, a full sha, in its `Cargo.toml`, and drops the old
/// pin's SDK.
pub(crate) fn repin(project: &Path, build: &str) -> Result<(), String> {
    let path = project.join("Cargo.toml");
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let item = &mut doc["package"]["metadata"]["horizon"]["sdk"];
    // The pin's own comment and spacing stay: only its value changes.
    match item.as_value_mut() {
        Some(value) => crate::internals::set_string(value, build),
        None => *item = toml_edit::value(build),
    }
    crate::internals::atomic_write_manifest(&path, doc.to_string())?;
    drop_sdk(project)
}

/// Drops the SDK of the project's old pin: the next command fetches the new one.
pub(crate) fn drop_sdk(project: &Path) -> Result<(), String> {
    match fs::remove_dir_all(project.join(DIR)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{DIR}: {e}")),
        _ => Ok(()),
    }
}

/// The verified index of the SDK of the build `text` names ([`resolve`]): what a new mod's pins
/// come from. Only `sdk.json` is read, and nothing is kept.
pub(crate) fn release_index(text: &str) -> Result<Index, String> {
    let base = Base::from_env();
    let trust = Trust::read(&base, !horizon_mod_package::manifest::revision(text))?;
    release_index_from(&base, &trust, text)
}

fn release_index_from(base: &Base, trust: &Trust, text: &str) -> Result<Index, String> {
    let build = resolve(base, trust, text)?;
    let trust = trust.refreshed_if_missing(base, &build)?;
    Ok(verified_index(base, &trust, &build)?.1)
}

/// The build id `text` names: a full sha as written; `nightly` or `nightly-<date>` through the newest
/// such Nightly the releases list offers (a `HORIZON_SDK_BASE` override: through that Nightly's
/// `sdk.json`); a short sha through the releases listed.
pub(crate) fn resolve(base: &Base, trust: &Trust, text: &str) -> Result<String, String> {
    let hex = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    };
    if horizon_mod_package::manifest::revision(text) {
        return Ok(text.to_owned());
    }
    // A Nightly name becomes a release tag, so a path segment: only its exact forms are taken.
    let nightly = text == "nightly"
        || text.strip_prefix("nightly-").is_some_and(|date| {
            date.len() == 10
                && date.bytes().enumerate().all(|(i, b)| match i {
                    4 | 7 => b == b'-',
                    _ => b.is_ascii_digit(),
                })
        });
    if nightly && let Some(list) = &trust.list {
        return listed_nightly(&base.hosts(trust), list, text);
    }
    if nightly && let Base::Dist { .. } = base {
        // An unsigned pointer could name an older, separately signed SDK.
        return Err(format!(
            "only Horizon's signed releases list names Nightly {text}, and its hosts serve none yet: run this again once they do (it fetches the list itself), or pin a build: --horizon <full sha>"
        ));
    }
    if nightly {
        let bytes = first(&base.hosts(trust), |host| {
            Ok(host.read(text, sdk::INDEX, SMALL)?)
        })
        .map_err(|e| {
            format!(
                "Nightly {text} has no SDK ({e}). Pin a build that has one: --horizon <full sha>"
            )
        })?;
        #[derive(serde::Deserialize)]
        struct Named {
            build: Commit,
        }
        #[derive(serde::Deserialize)]
        struct Commit {
            commit: String,
        }
        // Only a pointer: the build it names is verified when it is fetched.
        let named: Named = serde_json::from_slice(&bytes)
            .map_err(|e| format!("Nightly {text}'s {}: {e}", sdk::INDEX))?;
        if !horizon_mod_package::manifest::revision(&named.build.commit) {
            return Err(format!("Nightly {text}'s {} names no build", sdk::INDEX));
        }
        return Ok(named.build.commit);
    }
    if (7..40).contains(&text.len()) && hex(text) {
        return sdk_starting(&base.releases(trust)?, text);
    }
    Err(format!(
        "`{text}` is not a build: write `nightly`, `nightly-<YYYY-MM-DD>`, or a commit sha (7 to 40 hex digits)"
    ))
}

/// The SDK of the newest Nightly `list` offers named `text` (`nightly`, or `nightly-<date>` for
/// that day's). A Nightly's tag names its commit by 7 digits only, so its SDK is the listed one
/// whose build starts with them and whose pinned `sdk.json` doesn't name another Nightly (CI
/// publishes an SDK before its Nightly exists, so the index usually names none).
fn listed_nightly(hosts: &[Host], list: &Releases, text: &str) -> Result<String, String> {
    let nightly = list
        .tags
        .iter()
        .filter(|t| {
            horizon_release_sign::is_build(Channel::Nightly, &t.tag)
                && (text == "nightly" || t.tag[8..18] == text[8..])
        })
        .max_by_key(|t| &t.tag[8..18])
        .ok_or_else(|| format!("Horizon's releases list offers no Nightly {text}"))?;
    let (name, commit) = (&nightly.tag[..18], &nightly.tag[19..]);
    let found: Vec<&str> = list
        .tags
        .iter()
        .filter_map(|t| Some((t, t.tag.strip_prefix("sdk-")?)))
        .filter(|(t, build)| {
            horizon_mod_package::manifest::revision(build)
                && build.starts_with(commit)
                && first(hosts, |host| {
                    let pin = t.file(sdk::INDEX).ok_or("no sdk.json pin")?;
                    Index::read(&host.read_pinned(&t.tag, pin)?, build).map_err(|e| e.to_string())
                })
                .is_ok_and(|index| index.build.nightly.as_deref().is_none_or(|n| n == name))
        })
        .map(|(_, build)| build)
        .collect();
    match &found[..] {
        [one] => Ok(one.to_string()),
        [] => Err(format!(
            "{} has no SDK in Horizon's releases list",
            nightly.tag
        )),
        _ => Err(format!(
            "{} SDK builds say they are {}",
            found.len(),
            nightly.tag
        )),
    }
}

/// The one SDK release among `releases` whose build starts with `prefix`.
fn sdk_starting(releases: &[String], prefix: &str) -> Result<String, String> {
    let found: Vec<&str> = releases
        .iter()
        .filter_map(|tag| tag.strip_prefix("sdk-"))
        .filter(|build| build.starts_with(prefix) && horizon_mod_package::manifest::revision(build))
        .collect();
    match &found[..] {
        [one] => Ok(one.to_string()),
        [] => Err(format!("no SDK release for a build starting {prefix}")),
        _ => Err(format!(
            "{prefix} names {} SDK builds; write more of the sha",
            found.len()
        )),
    }
}

/// What SDK releases are checked against, from one reading of Horizon's signed lists: a listed SDK
/// by the list's pins, any other by its `SHA256SUMS` signed with the current roles' release keys.
#[derive(Clone)]
pub(crate) struct Trust {
    /// The current roles' release keys while their releases list is current: what a new download
    /// is checked by.
    keys: Vec<PublicKey>,
    /// The current roles' release keys whatever their list's state: what checks an SDK kept from
    /// before.
    kept_keys: Vec<PublicKey>,
    /// The current releases list, when there is one.
    list: Option<Releases>,
    /// Whether this reading has already refreshed Horizon's signed lists from the network.
    refreshed: bool,
    /// Why a host gave that refresh no good releases list. Another host may still have given one.
    list_problem: Option<String>,
    /// The keys Horizon's releases are signed with, whichever the roles name. They never let an
    /// SDK in: they only tell one the list doesn't name from one nobody at Horizon signed.
    signers: Vec<PublicKey>,
    /// The trust anchor used when refreshing Horizon's signed lists.
    anchor: Anchor<'static>,
}

impl Trust {
    /// From the records kept for Horizon's hosts, refreshed first when `refresh` or when no current
    /// releases list is stored: none yet (the built-in roles alone hold no list), or one a newer
    /// roles epoch superseded. A `HORIZON_SDK_BASE` override reads only what is stored. A damaged
    /// releases record refuses every download until it is repaired.
    pub(crate) fn read(base: &Base, refresh: bool) -> Result<Self, String> {
        Self::read_with(base, Anchor::built_in(), refresh)
    }

    fn read_with(base: &Base, anchor: Anchor<'static>, refresh: bool) -> Result<Self, String> {
        let records = records_of(base);
        dist_store::private_dir(&records, &anchor)?;
        let mut snapshot = dist_store::snapshot(&records, &anchor)?;
        let mut refreshed = false;
        if let Base::Dist { bases, .. } = base
            && (refresh || snapshot.releases().is_err())
        {
            let fetch = |url: &str, cap: usize| get(url, cap as u64);
            snapshot = dist_store::refresh(&records, &anchor, bases, fetch)?.snapshot;
            refreshed = true;
        }
        if let Some(dist::Record::Damaged(_)) = snapshot.releases {
            return Err(snapshot.releases().expect_err("a damaged record"));
        }
        let mut trust = Self::from_snapshot(&snapshot);
        trust.refreshed = refreshed;
        trust.list_problem = (snapshot.refused.iter().chain(&snapshot.failed))
            .find(|(kind, _)| *kind == dist::Kind::Releases)
            .map(|(_, why)| why.clone());
        trust.anchor = anchor;
        Ok(trust)
    }

    /// Refreshes Horizon's signed lists once when `base` is Horizon's hosts, this reading has not
    /// already refreshed, and the stored releases list does not list `sdk-<build>`.
    fn refreshed_if_missing<'a>(
        &'a self,
        base: &Base,
        build: &str,
    ) -> Result<Cow<'a, Self>, String> {
        let tag = format!("sdk-{build}");
        if self.refreshed
            || !matches!(base, Base::Dist { .. })
            || self
                .list
                .as_ref()
                .is_some_and(|list| list.tag(&tag).is_some())
        {
            return Ok(Cow::Borrowed(self));
        }
        Ok(Cow::Owned(Self::read_with(
            base,
            self.anchor.clone(),
            true,
        )?))
    }

    /// [`Trust::read`] for `build`'s SDK: when the stored releases list does not name it (a pin
    /// newer than the list, #25144), the lists are read again first, so the fetch and every
    /// download it authorizes (slices, build data) check against the current pins and keys
    /// instead of falling back to a by-name signature check the release was not signed with.
    /// Offline, the stored trust stays. Callers that already refreshed (a Nightly name) keep
    /// theirs: their list names the build, so nothing is read again.
    pub(crate) fn read_for(base: &Base, build: &str) -> Result<Self, String> {
        Ok(Self::read(base, false)?.or_refreshed(build, || Self::read(base, true)))
    }

    /// `self` when its list names `build`'s SDK, else what `refresh` gives, else `self`.
    fn or_refreshed(self, build: &str, refresh: impl FnOnce() -> Result<Self, String>) -> Self {
        let tag = format!("sdk-{build}");
        if self
            .list
            .as_ref()
            .is_some_and(|list| list.tag(&tag).is_some())
        {
            return self;
        }
        refresh().unwrap_or(self)
    }

    /// From the records already stored for Horizon's hosts, without creating directories,
    /// writing anything, or contacting the network.
    pub(crate) fn read_stored(base: &Base) -> Result<Self, String> {
        let records = records_of(base);
        let anchor = Anchor::built_in();
        let snapshot = dist_store::snapshot(&records, &anchor)?;
        if let Some(dist::Record::Damaged(_)) = snapshot.releases {
            return Err(snapshot.releases().expect_err("a damaged record"));
        }
        Ok(Self::from_snapshot(&snapshot))
    }

    /// Trust by `snapshot`: its roles' release keys check what is kept whatever its releases
    /// list's state, and authorise a new download only while that list is current, as the
    /// launcher's do.
    fn from_snapshot(snapshot: &dist_store::Snapshot) -> Self {
        let list = snapshot.releases().ok().cloned();
        // `sdk_keys_for` of a repository without release keys is only a debug build's
        // `HORIZON_SDK_TRUSTED_KEY`, the daily run's throwaway SDK key.
        let debug = horizon_release_sign::sdk_keys_for("");
        let roles = &snapshot.roles.releases;
        let mut keys = if list.is_some() {
            roles.clone()
        } else {
            Vec::new()
        };
        keys.extend(debug.iter().cloned());
        let mut kept_keys = roles.clone();
        kept_keys.extend(debug);
        Self {
            keys,
            kept_keys,
            list,
            refreshed: true,
            list_problem: None,
            signers: horizon_release_sign::trusted_keys(),
            anchor: Anchor::built_in(),
        }
    }

    #[cfg(test)]
    fn empty() -> Self {
        Self {
            keys: Vec::new(),
            kept_keys: Vec::new(),
            list: None,
            refreshed: true,
            list_problem: None,
            signers: Vec::new(),
            anchor: Anchor::built_in(),
        }
    }
}

/// Where `base`'s records are kept.
fn records_of(base: &Base) -> PathBuf {
    match base {
        Base::Dist { records, .. } => records.clone(),
        _ => records(),
    }
}

/// The records of Horizon's signed lists, beside the game's jar store in the game's home.
fn records() -> PathBuf {
    crate::jar::default_jar_store().with_file_name("cargo-horizon-mod/dist")
}

/// Where SDK releases are read from.
pub(crate) enum Base {
    /// Horizon's download hosts: the releases list's, else these URL templates with `{tag}` and
    /// `{file}`; and the folder holding the list's records.
    Dist {
        bases: Vec<String>,
        records: PathBuf,
    },
    /// `<url>/<release>/<file>`.
    Url(String),
    /// `<folder>/<release>/<file>`.
    Folder(PathBuf),
}

impl Base {
    /// `HORIZON_SDK_BASE`, a URL (`http://` or `https://`) or a folder, else Horizon's hosts.
    pub(crate) fn from_env() -> Self {
        match std::env::var("HORIZON_SDK_BASE") {
            Ok(base) if base.starts_with("https://") || base.starts_with("http://") => {
                Self::Url(base.trim_end_matches('/').to_owned())
            }
            Ok(base) if !base.is_empty() => Self::Folder(base.into()),
            _ => Self::Dist {
                bases: horizon_addresses::DIST_BASES
                    .iter()
                    .map(|base| base.to_string())
                    .collect(),
                records: records(),
            },
        }
    }

    /// The hosts to try, in order.
    fn hosts<'a>(&'a self, trust: &'a Trust) -> Vec<Host<'a>> {
        match self {
            Self::Dist { bases, .. } => trust
                .list
                .as_ref()
                // Tests only: a signed list takes https bases alone, so a test with a local
                // http server signs an empty list and keeps its own bases.
                .filter(|list| !(cfg!(test) && list.bases.is_empty()))
                .map_or(bases, |list| &list.bases)
                .iter()
                .map(|base| Host::Template(base))
                .collect(),
            Self::Url(base) => vec![Host::Url(base)],
            Self::Folder(base) => vec![Host::Folder(base)],
        }
    }

    /// The release names there are: a folder's entries, or the releases list's.
    fn releases(&self, trust: &Trust) -> Result<Vec<String>, String> {
        match self {
            Self::Folder(base) => Ok(fs::read_dir(base)
                .map_err(|e| format!("{}: {e}", base.display()))?
                .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                .collect()),
            Self::Dist { .. } => Ok(trust
                .list
                .iter()
                .flat_map(|list| &list.tags)
                .map(|t| t.tag.clone())
                .collect()),
            Self::Url(base) => Err(format!(
                "{base} lists no releases: write the build's full sha"
            )),
        }
    }
}

/// One place an SDK release's files are read from.
enum Host<'a> {
    /// A URL template with `{tag}` and `{file}`.
    Template(&'a str),
    Url(&'a str),
    Folder(&'a Path),
}

impl Host<'_> {
    fn url(&self, release: &str, file: &str) -> String {
        match self {
            Self::Template(base) => dist::fill(base, release, file),
            Self::Url(base) => format!("{base}/{release}/{file}"),
            Self::Folder(base) => base.join(release).join(file).display().to_string(),
        }
    }

    fn open(&self, release: &str, file: &str) -> Result<Box<dyn Read>, Unread> {
        let url = self.url(release, file);
        let kind = match self {
            // Tests serve plain http on the loopback.
            Self::Template(_) => RouteKind::Dist {
                https_only: !cfg!(test),
            },
            Self::Url(_) => RouteKind::Url {
                https_only: horizon_port_pack::net::scheme_of(&url)
                    .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https")),
            },
            Self::Folder(base) => {
                let path = base.join(release).join(file);
                // A base folder that isn't there (mistyped, unmounted) answers nothing.
                let file = fs::File::open(&path).map_err(|e| Unread {
                    missing: e.kind() == std::io::ErrorKind::NotFound && base.is_dir(),
                    why: format!("{}: {e}", path.display()),
                })?;
                return Ok(Box::new(file));
            }
        };
        let response = open_url(&url, kind)?;
        Ok(Box::new(response.into_reader()))
    }

    /// The release's file, refused past `limit` bytes.
    fn read(&self, release: &str, file: &str, limit: u64) -> Result<Vec<u8>, Unread> {
        Ok(capped(
            self.open(release, file)?,
            &self.url(release, file),
            limit,
        )?)
    }

    /// The release's file the releases list pins: exactly its size and SHA-256.
    fn read_pinned(&self, release: &str, pin: &dist::File) -> Result<Vec<u8>, Unread> {
        let bytes = self.read(release, &pin.name, pin.size)?;
        matches_pin(release, pin, &bytes)?;
        Ok(bytes)
    }
}

/// Why a release's file wasn't read. `missing` when the host answered that it has no such file (a
/// base folder without it, an HTTP 404): never for a base folder that isn't there, a failed
/// connection, a server error or a wrong copy.
#[derive(Debug)]
pub(crate) struct Unread {
    pub(crate) why: String,
    pub(crate) missing: bool,
}

impl From<String> for Unread {
    fn from(why: String) -> Self {
        Self {
            why,
            missing: false,
        }
    }
}

impl From<Unread> for String {
    fn from(unread: Unread) -> Self {
        unread.why
    }
}

/// [`first`] for the file that opens a release: `missing` only when every host answered it has
/// none, so one host that failed otherwise, or no host at all, keeps it an error, and that host's
/// error is the one given.
fn first_of_release<T>(
    hosts: &[Host],
    mut attempt: impl FnMut(&Host) -> Result<T, Unread>,
) -> Result<T, Unread> {
    let mut failed = None;
    first(hosts, |host| {
        attempt(host).map_err(|e| {
            if !e.missing {
                failed = Some(e.why.clone());
            }
            e.why
        })
    })
    .map_err(|why| Unread {
        missing: !hosts.is_empty() && failed.is_none(),
        why: failed.unwrap_or(why),
    })
}

fn matches_pin(release: &str, pin: &dist::File, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() as u64 != pin.size || format!("{:x}", Sha256::digest(bytes)) != pin.sha256 {
        return Err(format!(
            "{release}: its {} is not the one Horizon's releases list pins",
            pin.name
        ));
    }
    Ok(())
}

/// A file the releases list pins for a listed SDK must be the one its `sdk.json` pins too.
fn agrees(listed: Option<&dist::Tag>, index: &Index, name: &str) -> Result<(), String> {
    let Some(pin) = listed.and_then(|entry| entry.file(name)) else {
        return Ok(());
    };
    let tag = format!("sdk-{}", index.build.commit);
    let asset = index.asset(name).map_err(|e| format!("{tag}: {e}"))?;
    if asset.size != pin.size || asset.sha256 != pin.sha256 {
        return Err(format!(
            "{tag}: Horizon's releases list and its {} pin different {name} files",
            sdk::INDEX
        ));
    }
    Ok(())
}

/// Maximum redirect hops followed for an SDK download.
const MAX_REDIRECTS: usize = 5;

#[derive(Clone, Copy)]
enum RouteKind {
    /// Horizon's distribution hosts (signed lists and release templates).
    Dist { https_only: bool },
    /// Plain URL override (`HORIZON_SDK_BASE`).
    Url { https_only: bool },
}

/// `url` from Horizon's hosts, refused past `limit` bytes.
fn get(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let response = open_url(
        url,
        RouteKind::Dist {
            https_only: !cfg!(test),
        },
    )
    .map_err(String::from)?;
    capped(response.into_reader(), url, limit)
}

fn open_url(url: &str, kind: RouteKind) -> Result<ureq::Response, Unread> {
    let https_only = match kind {
        RouteKind::Dist { https_only } | RouteKind::Url { https_only } => https_only,
    };
    follow_with(
        url,
        https_only,
        horizon_port_pack::net::spec_for,
        |hop, proxy| {
            let agent = match kind {
                RouteKind::Dist { https_only } => dist_agent_for(proxy, https_only),
                RouteKind::Url { https_only } => url_agent_for(proxy, https_only),
            };
            agent.get(hop).call().map_err(|e| Unread {
                missing: matches!(e, ureq::Error::Status(404, _)),
                // Not `{e}`: ureq's message carries the URL with its userinfo.
                why: format!("{}: {}", display_url_str(hop), describe(&e)),
            })
        },
    )
}

/// Follows up to [`MAX_REDIRECTS`] redirects manually, re-deciding the proxy route and checking
/// the URL scheme on every hop. Cross-origin redirects drop any URL userinfo from the previous hop.
fn follow_with(
    url: &str,
    https_only: bool,
    mut route: impl FnMut(&str) -> Option<String>,
    mut send: impl FnMut(&str, Option<&str>) -> Result<ureq::Response, Unread>,
) -> Result<ureq::Response, Unread> {
    let mut current = url::Url::parse(url).map_err(|e| format!("{}: {e}", display_url_str(url)))?;
    checked_hop(&current, https_only)?;
    for _ in 0..=MAX_REDIRECTS {
        let proxy = route(current.as_str());
        let response = send(current.as_str(), proxy.as_deref())?;
        if !(300..400).contains(&response.status()) {
            return Ok(response);
        }
        let location = response
            .header("Location")
            .ok_or_else(|| format!("{}: redirect without Location", display_url(&current)))?;
        let next = current
            .join(location)
            .map_err(|e| format!("{}: invalid redirect Location: {e}", display_url(&current)))?;
        // Never back to plaintext once a hop was HTTPS, even on an HTTP mirror.
        checked_hop(&next, https_only || current.scheme() == "https")?;
        current = next;
    }
    Err(format!("{}: too many redirects", display_url(&current)).into())
}

/// A request failure without its URL.
fn describe(error: &ureq::Error) -> String {
    match error {
        ureq::Error::Status(code, _) => format!("status code {code}"),
        ureq::Error::Transport(t) => match t.message() {
            Some(message) => format!("{}: {message}", t.kind()),
            None => t.kind().to_string(),
        },
    }
}

fn checked_hop(url: &url::Url, https_only: bool) -> Result<(), String> {
    match url.scheme() {
        "https" => Ok(()),
        "http" if !https_only => Ok(()),
        _ if https_only => Err(format!(
            "{}: refused non-HTTPS download URL",
            display_url(url)
        )),
        scheme => Err(format!(
            "{}: refused unsupported URL scheme `{scheme}`",
            display_url(url)
        )),
    }
}

fn display_url(url: &url::Url) -> String {
    if url.username().is_empty() && url.password().is_none() {
        return url.as_str().to_owned();
    }
    let mut redacted = url.clone();
    let _ = redacted.set_username("");
    let _ = redacted.set_password(None);
    redacted.into()
}

fn display_url_str(url: &str) -> String {
    url::Url::parse(url)
        .map(|parsed| display_url(&parsed))
        .unwrap_or_else(|_| url.to_owned())
}

fn capped(body: impl Read, url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    body.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{url}: {e}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{url} is larger than {limit} bytes"));
    }
    Ok(bytes)
}

/// The agent for Horizon's hosts: the environment's proxy, redirects disabled (followed per hop
/// in [`follow_with`]), and `https_only` enforced on every hop.
#[cfg(test)]
fn dist_agent(url: &str, https_only: bool) -> ureq::Agent {
    let proxy = horizon_port_pack::net::spec_for(url);
    dist_agent_for(proxy.as_deref(), https_only)
}

fn dist_agent_for(proxy: Option<&str>, https_only: bool) -> ureq::Agent {
    let slot = if https_only {
        "sdk-dist"
    } else {
        "sdk-dist-any"
    };
    horizon_port_pack::net::keep(slot, proxy, |proxy| {
        let builder = ureq::AgentBuilder::new()
            .https_only(https_only)
            .redirects(0)
            .timeout_connect(std::time::Duration::from_secs(15))
            .timeout_read(std::time::Duration::from_secs(60));
        match proxy {
            Some(proxy) => builder.proxy(proxy).build(),
            None => builder.build(),
        }
    })
}

fn url_agent_for(proxy: Option<&str>, https_only: bool) -> ureq::Agent {
    let slot = if https_only { "sdk-url" } else { "sdk-url-any" };
    horizon_port_pack::net::keep(slot, proxy, |proxy| {
        let builder = ureq::AgentBuilder::new()
            .https_only(https_only)
            .redirects(0)
            .timeout_read(std::time::Duration::from_secs(30));
        match proxy {
            Some(proxy) => builder.proxy(proxy).build(),
            None => builder.build(),
        }
    })
}

/// The first of `hosts` `attempt` succeeds with, else the last host's error. Each attempt reads
/// and checks its files itself, so a host serving a wrong copy is passed over like one serving none.
fn first<T>(
    hosts: &[Host],
    mut attempt: impl FnMut(&Host) -> Result<T, String>,
) -> Result<T, String> {
    let mut why = "no host to fetch from".to_owned();
    for host in hosts {
        match attempt(host) {
            Ok(found) => return Ok(found),
            Err(e) => why = e,
        }
    }
    Err(why)
}

/// `dir`'s index and verified surface bytes when its stamp names `build` and the entry still
/// checks under `trust`: its `sdk.json` still trusted, its surface the one that index lists
/// (read no larger than the size that index lists), and the releases list's pins for the surface
/// (and, with `api`, the API source) that index's own. The API source in `dir` is the one that
/// index lists: a fetch swaps the whole entry in.
fn verify_kept(
    trust: &Trust,
    build: &str,
    dir: &Path,
    api: bool,
) -> Result<(Index, Vec<u8>), String> {
    let stamp = crate::bounded::read(&dir.join(STAMP), 40)?;
    if stamp != build {
        return Err(format!(
            "{} is for build {stamp}, not {build}",
            dir.display()
        ));
    }
    let bytes = crate::bounded::read(&dir.join(sdk::INDEX), SMALL)?;
    still_trusted(trust, true, build, dir, bytes.as_bytes())?;
    let index = Index::read(bytes.as_bytes(), build).map_err(|e| format!("sdk-{build}: {e}"))?;
    let listed = (trust.list.as_ref()).and_then(|list| list.tag(&format!("sdk-{build}")));
    agrees(listed, &index, SURFACE)?;
    let surface_path = dir.join(SURFACE);
    let surface_file =
        fs::File::open(&surface_path).map_err(|e| format!("{}: {e}", surface_path.display()))?;
    let surface = capped(
        surface_file,
        &surface_path.display().to_string(),
        index
            .asset(SURFACE)
            .map_err(|e| format!("sdk-{build}: {e}"))?
            .size,
    )?;
    index
        .verify(SURFACE, surface.as_slice())
        .map_err(|e| format!("sdk-{build}: {e}"))?;
    if api {
        agrees(listed, &index, API_SOURCE)?;
    }
    Ok((index, surface))
}

fn kept(trust: &Trust, build: &str, dir: &Path, api: bool) -> Option<(Index, Vec<u8>)> {
    verify_kept(trust, build, dir, api).ok()
}

/// `build`'s verified SDK in `dir`: reused while the entry there still checks under `trust`
/// ([`kept`]), else fetched afresh. With `api`, the API source is unpacked too; without, only the
/// small files are fetched.
pub(crate) fn fetch(
    base: &Base,
    trust: &Trust,
    build: &str,
    dir: &Path,
    api: bool,
) -> Result<PinnedSdk, String> {
    Ok(fetch_or_missing(base, trust, build, dir, api)?)
}

fn fetch_or_missing(
    base: &Base,
    trust: &Trust,
    build: &str,
    dir: &Path,
    api: bool,
) -> Result<PinnedSdk, Unread> {
    if let Some((index, surface)) = kept(trust, build, dir, api) {
        return Ok(pinned(index, dir, surface));
    }
    let trust = trust.refreshed_if_missing(base, build)?;
    if matches!(trust, Cow::Owned(_))
        && let Some((index, surface)) = kept(&trust, build, dir, api)
    {
        return Ok(pinned(index, dir, surface));
    }
    let (index, surface) = fresh(base, &trust, build, dir, api)?;
    Ok(pinned(index, dir, surface))
}

/// `build`'s SDK fetched whole into a staging folder of this call's own, checked there, and only
/// then swapped in for the entry `dir`: the index it verified and its verified surface bytes.
/// Every SDK fetch takes this one path, and nothing else writes or deletes a cache entry.
fn fresh(
    base: &Base,
    trust: &Trust,
    build: &str,
    dir: &Path,
    api: bool,
) -> Result<(Index, Vec<u8>), Unread> {
    let staging = claim_staging(dir, build)?;
    let fetched = fetch_into(base, trust, build, &staging, api).and_then(|verified| {
        publish(&staging, dir)?;
        Ok(verified)
    });
    let _ = fs::remove_dir_all(&staging);
    fetched
}

/// An SDK's `sdk.json`, its parsed index, and for an SDK the releases list doesn't pin, the
/// `SHA256SUMS` and signature that vouch for it.
type VerifiedIndex = (Vec<u8>, Index, Option<(Vec<u8>, Vec<u8>)>);

/// `build`'s verified `sdk.json`, from the first host with a copy that checks.
fn verified_index(base: &Base, trust: &Trust, build: &str) -> Result<VerifiedIndex, Unread> {
    let tag = format!("sdk-{build}");
    let listed = trust.list.as_ref().and_then(|list| list.tag(&tag));
    first_of_release(&base.hosts(trust), |host| {
        let (bytes, proof) = match listed {
            Some(entry) => {
                let pin = entry.file(sdk::INDEX).ok_or_else(|| {
                    format!("{tag}: Horizon's releases list pins no {}", sdk::INDEX)
                })?;
                (host.read_pinned(&tag, pin)?, None)
            }
            None => {
                let (bytes, sums, signature) = by_name(host, trust, build, &tag)?;
                (bytes, Some((sums, signature)))
            }
        };
        let index = Index::read(&bytes, build).map_err(|e| format!("{tag}: {e}"))?;
        Ok((bytes, index, proof))
    })
}

/// `build`'s SDK verified into the empty folder `dir`, stamped last: its index and the verified
/// surface bytes (read no larger than the size that index lists). `missing` when every host
/// answered it has no such release (no `sdk.json` where the releases list pins one, else no
/// `SHA256SUMS` to fetch it by name) or, with `api`, no API source of it.
fn fetch_into(
    base: &Base,
    trust: &Trust,
    build: &str,
    dir: &Path,
    api: bool,
) -> Result<(Index, Vec<u8>), Unread> {
    let tag = format!("sdk-{build}");
    let hosts = base.hosts(trust);
    let listed = trust.list.as_ref().and_then(|list| list.tag(&tag));
    let (bytes, index, proof) = verified_index(base, trust, build)?;
    agrees(listed, &index, SURFACE)?;
    let surface = first(&hosts, |host| {
        let size = index
            .asset(SURFACE)
            .map_err(|e| format!("{tag}: {e}"))?
            .size;
        let surface = host.read(&tag, SURFACE, size)?;
        index
            .verify(SURFACE, surface.as_slice())
            .map_err(|e| format!("{tag}: {e}"))?;
        Ok(surface)
    })?;
    let write = |name: &str, bytes: &[u8]| {
        fs::write(dir.join(name), bytes).map_err(|e| format!("{}: {e}", dir.join(name).display()))
    };
    write(SURFACE, &surface)?;
    if api {
        agrees(listed, &index, API_SOURCE)?;
        unpack(&hosts, &index, API_SOURCE, dir, "api", API_LIMIT)?;
    }
    if let Some((sums, signature)) = proof {
        // Kept so a later download for this SDK checks it again under the roles of that day.
        write(horizon_release_sign::SUMS, &sums)?;
        write(horizon_release_sign::SIGNATURE, &signature)?;
    }
    write(sdk::INDEX, &bytes)?;
    write(STAMP, build.as_bytes())?;
    Ok((index, surface))
}

/// An unlisted SDK's `sdk.json` from `host`, with the `SHA256SUMS` and signature that vouch for it.
/// `missing` only when the host has no `SHA256SUMS`.
fn by_name(
    host: &Host,
    trust: &Trust,
    build: &str,
    tag: &str,
) -> Result<(Vec<u8>, Vec<u8>, Vec<u8>), Unread> {
    let sums = (host.read(tag, horizon_release_sign::SUMS, MAX_SUMS)).map_err(|e| Unread {
        why: format!(
            "game build {build} has no signed SDK (release {tag}): {}{}",
            e.why,
            if e.missing && matches!(host, Host::Template(_)) {
                ". If it was only just released, it can take an hour to get there: try again later"
            } else {
                ""
            }
        ),
        ..e
    })?;
    let signature = host.read(tag, horizon_release_sign::SIGNATURE, MAX_SUMS);
    let signature = signature.map_err(String::from)?;
    let bytes = host.read(tag, sdk::INDEX, SMALL).map_err(String::from)?;
    signed_index(trust, false, tag, &sums, &signature, &bytes)?;
    Ok((bytes, sums, signature))
}

/// Whether `bytes` is the `sdk.json` that `sums` lists, signed for `tag` with the current roles'
/// release keys: those for an SDK `kept` from before, else those for a new download.
fn signed_index(
    trust: &Trust,
    kept: bool,
    tag: &str,
    sums: &[u8],
    signature: &[u8],
    bytes: &[u8],
) -> Result<(), String> {
    let keys = if kept { &trust.kept_keys } else { &trust.keys };
    // An override reads only the stored lists, so a missing or outdated list is fetched by one run
    // without it.
    let how = if std::env::var_os("HORIZON_SDK_BASE").is_some_and(|base| !base.is_empty()) {
        "run once without HORIZON_SDK_BASE to fetch"
    } else {
        "run again with network access to fetch"
    };
    if keys.is_empty() && !trust.kept_keys.is_empty() {
        return Err(format!(
            "{tag}: Horizon's releases list isn't current, so it authorises no new SDK download: \
             {how} the current one"
        ));
    }
    if keys.is_empty() {
        return Err(format!(
            "Horizon's signed lists haven't been fetched yet: {how} them"
        ));
    }
    let signature = String::from_utf8_lossy(signature);
    let digest = format!("{:x}", Sha256::digest(bytes));
    let names_index = |listed: &[(String, String)]| {
        (listed.iter()).any(|(name, sha)| name == sdk::INDEX && *sha == digest)
    };
    let listed = horizon_release_sign::verify(tag, sums, &signature, keys).map_err(|why| {
        // Still refused, but an SDK Horizon did sign, with the `sdk.json` it signed, was not
        // tampered with: the list is behind.
        let message = horizon_release_sign::message(tag, sums);
        if horizon_release_sign::signs(&message, &signature, &trust.signers)
            && horizon_release_sign::parse_sums(&String::from_utf8_lossy(sums))
                .is_ok_and(|listed| names_index(&listed))
        {
            not_listed(trust, tag)
        } else {
            why
        }
    })?;
    if !names_index(&listed) {
        return Err(format!(
            "{tag}: its {} is not the one its signed {} list",
            sdk::INDEX,
            horizon_release_sign::SUMS
        ));
    }
    Ok(())
}

/// Why `tag`, an SDK Horizon signed that the releases list at hand doesn't name, is refused, and
/// what to do about it.
fn not_listed(trust: &Trust, tag: &str) -> String {
    let fix = if std::env::var_os("HORIZON_SDK_BASE").is_some_and(|base| !base.is_empty()) {
        "HORIZON_SDK_BASE keeps the list from being updated: run once without it".to_owned()
    } else {
        let problem = (trust.list_problem.as_ref())
            .map(|why| format!(". One download of the list failed: {why}"))
            .unwrap_or_default();
        format!(
            "A new SDK is added to the list a few minutes after its files: try again then. If \
             it's an old one, move to a newer build: cargo horizon-mod update{problem}"
        )
    };
    format!(
        "{tag} is signed by Horizon, but the releases list this computer has doesn't name it, so \
         it was not installed. {fix}"
    )
}

/// Whether the SDK cached in `dir` (its `sdk.json`, `bytes`) is still trusted today: by the
/// releases list's pin when the list offers it, else by its kept `SHA256SUMS` and signature under
/// the current roles' release keys: those for what is `kept`, else those for a new download.
fn still_trusted(
    trust: &Trust,
    kept: bool,
    build: &str,
    dir: &Path,
    bytes: &[u8],
) -> Result<(), String> {
    let tag = format!("sdk-{build}");
    if let Some(entry) = trust.list.as_ref().and_then(|list| list.tag(&tag)) {
        let pin = entry
            .file(sdk::INDEX)
            .ok_or_else(|| format!("{tag}: Horizon's releases list pins no {}", sdk::INDEX))?;
        return matches_pin(&tag, pin, bytes);
    }
    let read = |name: &str| crate::bounded::read(&dir.join(name), MAX_SUMS);
    signed_index(
        trust,
        kept,
        &tag,
        read(horizon_release_sign::SUMS)?.as_bytes(),
        read(horizon_release_sign::SIGNATURE)?.as_bytes(),
        bytes,
    )
}

/// Downloads the archive `name` that `index` lists into `dir`, as `<into>.<name>`, and unpacks it,
/// verified, into `dir`'s folder `into`: with `into` a name of the call's own, no other call writes
/// the bytes it verified. A host's copy is removed before the next host is tried. `missing` when
/// every host answered it has no such archive.
fn unpack(
    hosts: &[Host],
    index: &Index,
    name: &str,
    dir: &Path,
    into: &str,
    limit: u64,
) -> Result<(), Unread> {
    let tag = format!("sdk-{}", index.build.commit);
    let archive = dir.join(format!("{into}.{name}"));
    let size = index.asset(name).map_err(|e| format!("{tag}: {e}"))?.size;
    first_of_release(hosts, |host| {
        let result = (|| -> Result<(), Unread> {
            // One byte past the listed size is enough to refuse it.
            let mut body = host.open(&tag, name)?.take(size.saturating_add(1));
            let mut file =
                fs::File::create(&archive).map_err(|e| format!("{}: {e}", archive.display()))?;
            let copied =
                std::io::copy(&mut body, &mut file).map_err(|e| format!("{tag}/{name}: {e}"))?;
            drop(file);
            if copied != size {
                return Err(format!(
                    "{tag}: {name} is {copied} bytes, not the {size} its {} lists",
                    sdk::INDEX
                )
                .into());
            }
            sdk::unpack(index, name, &archive, &dir.join(into), limit)
                .map_err(|e| format!("{tag}: {e}").into())
        })();
        let _ = fs::remove_file(&archive);
        result
    })
}

fn pinned(index: Index, dir: &Path, surface_bytes: Vec<u8>) -> PinnedSdk {
    let build = index.build.commit.clone();
    let short = &build[..7];
    PinnedSdk {
        name: match &index.build.nightly {
            Some(nightly) => format!("{nightly} ({short})"),
            None => short.to_owned(),
        },
        index,
        build,
        dir: dir.to_owned(),
        surface: dir.join(SURFACE),
        surface_bytes,
        surface_parsed: std::sync::OnceLock::new(),
    }
}

/// `text` (a Nightly name or a sha)'s build, its small files only (`sdk.json`, `surface.json`),
/// in the project's `.horizon/cache/<build>/`, verified as the pinned SDK is, without repinning.
/// The build is named and fetched with one reading of the signed lists.
pub(crate) fn fetch_build(project: &Path, text: &str) -> Result<PinnedSdk, String> {
    let base = Base::from_env();
    let trust = Trust::read(&base, !horizon_mod_package::manifest::revision(text))?;
    let build = resolve(&base, &trust, text)?;
    // A full-SHA text reads without refreshing above; a pin newer than the stored list
    // refreshes the same way `read_for` does for the pinned paths (#25144).
    let trust = trust.or_refreshed(&build, || Trust::read(&base, true));
    let dir = project.join(CACHE).join(&build);
    fetch(&base, &trust, &build, &dir, false)
}

/// Reuse an authenticated build cache, but never publish a history-only fetch there.
/// A catalog command may finish unpacking its archive while this report is downloading.
pub(crate) fn fetch_predecessor(
    base: &Base,
    trust: &Trust,
    project: &Path,
    build: &str,
) -> Result<PinnedSdk, String> {
    let cache = project.join(CACHE);
    let entry = cache.join(build);
    if let Some((index, surface)) = kept(trust, build, &entry, false) {
        return Ok(pinned(index, &entry, surface));
    }
    let history = cache.join("history").join(build);
    fetch(base, trust, build, &history, false)
}

/// Load a Wasm boundary on demand. Older SDKs may have no calls.json. Never substitute
/// the source surface for a missing boundary or trust a cached file without its signed pin.
pub(crate) fn boundary(sdk: &PinnedSdk) -> Result<mod_surface::boundary::Boundary, String> {
    let base = Base::from_env();
    let trust = Trust::read(&base, false)?;
    boundary_from(&base, &trust, sdk)
}

fn boundary_from(
    base: &Base,
    trust: &Trust,
    sdk: &PinnedSdk,
) -> Result<mod_surface::boundary::Boundary, String> {
    const CALLS: &str = "calls.json";
    let tag = format!("sdk-{}", sdk.build);
    let (index, _) = verify_kept(trust, &sdk.build, &sdk.dir, false)?;
    agrees(
        trust.list.as_ref().and_then(|list| list.tag(&tag)),
        &index,
        CALLS,
    )?;
    let size = index.asset(CALLS).map_err(|e| format!("{tag}: {e}"))?.size;
    let path = sdk.dir.join(CALLS);
    let verify = |bytes: &[u8]| {
        index
            .verify(CALLS, bytes)
            .map_err(|e| format!("{tag}: {e}"))?;
        mod_surface::boundary::Boundary::read(bytes).map_err(|e| format!("{tag}/{CALLS}: {e}"))
    };
    if let Ok(file) = fs::File::open(&path)
        && let Ok(bytes) = capped(file, CALLS, size)
        && let Ok(checked) = verify(&bytes)
    {
        return Ok(checked);
    }
    first(&base.hosts(trust), |host| {
        let bytes = host.read(&tag, CALLS, size)?;
        let checked = verify(&bytes)?;
        crate::internals::atomic_write(
            &path,
            String::from_utf8(bytes).map_err(|e| e.to_string())?,
        )?;
        Ok(checked)
    })
}

/// The folder holding `build`'s build data, from its signed SDK's `build-data.tar.xz`, unpacked
/// once into `.horizon/cache/<build>/build-data-<sha>/`. A build with no SDK release is refused by name;
/// nothing else is read. Each build's folder stays after a repin, so an update can still show the
/// old pin's signatures once its release is gone, while its kept `sdk.json` still checks.
pub(crate) fn build_data(project: &Path, build: &str) -> Result<PathBuf, String> {
    let base = Base::from_env();
    let trust = Trust::read_for(&base, build)?;
    build_data_from(&base, &trust, project, build).map_err(|error| match error {
        BuildDataError::MovedOn(why) => {
            let trust = Trust::read_stored(&base).unwrap_or(trust);
            moved_on(&base, &trust, build, why)
        }
        BuildDataError::Other(why) => why,
    })
}

/// [`build_data`] for the builds `update` moves between: a [`BuildDataError::MovedOn`] holds only
/// why, with no newer build looked up to name.
pub(crate) fn update_build_data(project: &Path, build: &str) -> Result<PathBuf, BuildDataError> {
    let base = Base::from_env();
    build_data_from(&base, &Trust::read_for(&base, build)?, project, build)
}

/// Why build data was refused.
#[derive(Debug)]
pub(crate) enum BuildDataError {
    /// No build data here can be used, and every host answered that the release, or its build
    /// data, is gone: why. Nothing can verify the build's catalog any more, so the mod moves to a
    /// newer build ([`moved_on`]).
    MovedOn(String),
    /// Any other refusal, a failed connection or a copy that fails its checks among them.
    Other(String),
}

impl From<String> for BuildDataError {
    fn from(why: String) -> Self {
        Self::Other(why)
    }
}

impl From<BuildDataError> for String {
    fn from(error: BuildDataError) -> Self {
        match error {
            BuildDataError::MovedOn(why) | BuildDataError::Other(why) => why,
        }
    }
}

impl std::fmt::Display for BuildDataError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MovedOn(why) | Self::Other(why) => f.write_str(why),
        }
    }
}

/// Why `build`'s build data is refused: none here can be used, and it can't be fetched again
/// (`why`), so the mod moves to a newer build, named when the lists name one.
fn moved_on(base: &Base, trust: &Trust, build: &str, why: String) -> String {
    let newer = resolve(base, trust, "nightly")
        .ok()
        .filter(|newer| newer != build);
    let to = newer.as_deref().unwrap_or("nightly");
    format!(
        "game build {build}'s build data can't be used or fetched again ({why}). Move the mod to \
         a newer build: cargo horizon-mod update --horizon {to}"
    )
}

/// The folder in the cache entry `dir` for build data from the archive `sha256`, named by it
/// (`build-data-<64 hex>`): two archives never share one. None for anything but a SHA-256.
fn data_folder(dir: &Path, sha256: &str) -> Option<PathBuf> {
    (sha256.len() == 64
        && sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    .then(|| dir.join(format!("{BUILD_DATA}-{sha256}")))
}

/// The build-data folders in the cache entry `dir`, from any archive or from before the stamps.
#[cfg(test)]
fn data_folders(dir: &Path) -> impl Iterator<Item = PathBuf> {
    (fs::read_dir(dir).into_iter().flatten().flatten())
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(BUILD_DATA))
        .map(|entry| entry.path())
}

/// The build data's folder in the cache entry `dir` when it was unpacked from the archive `index`
/// lists: the folder is put in place whole, after it unpacked from that verified archive, with
/// its stamp naming the archive's sha256 inside.
fn unpacked(dir: &Path, index: &Index) -> Option<PathBuf> {
    let archive = index.asset(build_data::ARCHIVE).ok()?;
    let into = data_folder(dir, &archive.sha256)?;
    fs::read_to_string(into.join(BUILD_DATA_STAMP))
        .is_ok_and(|sha| sha == archive.sha256)
        .then_some(into)
}

fn build_data_from(
    base: &Base,
    trust: &Trust,
    project: &Path,
    build: &str,
) -> Result<PathBuf, BuildDataError> {
    let dir = project.join(CACHE).join(build);
    // Build data every host answers is gone, the release's or only its archive, has moved on,
    // whatever is kept here: nothing can verify it any more. A failed connection or a copy that
    // fails its checks stays an error, so the mod isn't moved over a release that is still there.
    let refused = |e: Unread| match e.missing {
        true => BuildDataError::MovedOn(e.why),
        false => BuildDataError::Other(e.why),
    };
    // A cached `sdk.json` authorizes no new download by itself: it is used only while the entry
    // checks under today's roles or releases list ([`kept`]). Otherwise the SDK is fetched again,
    // as any miss is, and the index that fetch verified is the one used.
    let (trust, index) = match kept(trust, build, &dir, false) {
        Some((index, _surface)) => (Cow::Borrowed(trust), index),
        None => {
            let trust = trust.refreshed_if_missing(base, build)?;
            let index = if matches!(trust, Cow::Owned(_))
                && let Some((index, _surface)) = kept(&trust, build, &dir, false)
            {
                index
            } else {
                fresh(base, &trust, build, &dir, false).map_err(refused)?.0
            };
            (trust, index)
        }
    };
    let trust = trust.as_ref();
    agrees(
        trust
            .list
            .as_ref()
            .and_then(|list| list.tag(&format!("sdk-{build}"))),
        &index,
        build_data::ARCHIVE,
    )?;
    // Unpacked from the archive this index lists: used while the index still checks, as above.
    // Build data from another archive, or kept from before its stamp, is unpacked again.
    if let Some(into) = unpacked(&dir, &index) {
        return Ok(into);
    }
    // A miss downloads new bytes: like any new download that needs the current list, so the index
    // must be at its pin or signed by its keys. Today's roles alone vouch only for what is kept.
    let bytes = fs::read(dir.join(sdk::INDEX)).map_err(|e| format!("{DIR}: {e}"))?;
    still_trusted(trust, false, build, &dir, &bytes)?;
    let archive = (index.asset(build_data::ARCHIVE)).map_err(|e| format!("sdk-{build}: {e}"))?;
    let into = data_folder(&dir, &archive.sha256).ok_or_else(|| {
        format!(
            "sdk-{build}: {} gives {} no SHA-256",
            sdk::INDEX,
            build_data::ARCHIVE
        )
    })?;
    // Unpacked under a name of this call's own and stamped there, then put in place as one
    // folder: a stamp never names an archive other than the files beside it.
    static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let own = format!(".{BUILD_DATA}-{}-{call}", std::process::id());
    let (fresh, aside) = (dir.join(&own), dir.join(format!("{own}-old")));
    let _ = fs::remove_dir_all(&fresh);
    unpack(
        &base.hosts(trust),
        &index,
        build_data::ARCHIVE,
        &dir,
        &own,
        BUILD_DATA_LIMIT,
    )
    .map_err(refused)?;
    let stamp = fresh.join(BUILD_DATA_STAMP);
    let placed = fs::write(&stamp, &archive.sha256)
        .map_err(|e| format!("{}: {e}", stamp.display()))
        .and_then(|()| match fs::rename(&into, &aside) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("{}: {e}", into.display()))
            }
            _ => fs::rename(&fresh, &into).map_err(|e| format!("{}: {e}", into.display())),
        });
    let _ = fs::remove_dir_all(&aside);
    let _ = fs::remove_dir_all(&fresh);
    match placed {
        // Build data from other archives stays: a folder named like it may not be the cache's own.
        Ok(()) => Ok(into),
        // Another call put its folder in place meanwhile: used when it is this index's archive's.
        Err(e) => unpacked(&dir, &index).ok_or(BuildDataError::Other(e)),
    }
}

/// A new folder beside the cache entry `dir` for one fetch of `build`, `.<build>-<pid>-<n>`, made
/// by this call alone: a name already taken is passed over, never entered. Such folders (and their
/// `-old` entries) older than a day, which a killed call left, are cleared first.
fn claim_staging(dir: &Path, build: &str) -> Result<PathBuf, String> {
    let cache = dir.parent().expect("a cache entry is in the cache folder");
    fs::create_dir_all(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let number = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    for entry in fs::read_dir(cache).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = name
            .strip_prefix(&format!(".{build}-"))
            .is_some_and(|rest| {
                let rest = rest.strip_suffix("-old").unwrap_or(rest);
                rest.split_once('-')
                    .is_some_and(|(pid, n)| number(pid) && number(n))
            });
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > std::time::Duration::from_secs(24 * 60 * 60));
        if ours && stale {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let mut n = 0u64;
    loop {
        let staging = cache.join(format!(".{build}-{}-{n}", std::process::id()));
        match fs::create_dir(&staging) {
            Ok(()) => return Ok(staging),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(format!("{}: {e}", staging.display())),
        }
    }
}

/// Swaps the verified, stamped entry `staging` in for the cache entry `dir` as one folder: the old
/// entry is moved aside first and put back if the swap fails, so a stamp never covers a mix of old
/// and new files. An entry another call swapped in meanwhile is never taken, whatever its stamp:
/// its files were checked under that call's list, and this call's index doesn't vouch for them.
fn publish(staging: &Path, dir: &Path) -> Result<(), String> {
    let mut aside = staging.as_os_str().to_owned();
    aside.push("-old");
    let aside = PathBuf::from(aside);
    let marker = set_aside(dir, &aside)?;
    if let Err(e) = fs::rename(staging, dir) {
        if let Some(marker) = marker
            && fs::rename(&aside, dir).is_ok()
        {
            let _ = fs::remove_file(dir.join(marker));
            return Err(format!("{}: {e}", dir.display()));
        }
        return Err(format!(
            "{}: {e}; another command changed the SDK there meanwhile: run this again",
            dir.display()
        ));
    }
    let _ = fs::remove_dir_all(&aside);
    Ok(())
}

/// Moves the entry `dir` to `aside`, if there is one: the name of the marker it went with. A new
/// file made in it first dates the folder now, so another call's cleanup of day-old staging folders
/// never takes it mid-swap. The file is made only where nothing is (`create_new`), so no existing
/// file or link is ever opened, and it is removed again if the move fails.
fn set_aside(dir: &Path, aside: &Path) -> Result<Option<String>, String> {
    let mut n = 0u64;
    let name = loop {
        let name = format!(".aside-{}-{n}", std::process::id());
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(&name))
        {
            Ok(_) => break name,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", dir.join(&name).display())),
        }
    };
    match fs::rename(dir, aside) {
        Ok(()) => Ok(Some(name)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => {
            let _ = fs::remove_file(dir.join(&name));
            Err(format!("{}: {e}", dir.display()))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
