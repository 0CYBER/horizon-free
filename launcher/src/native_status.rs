//! Whether an instance plays its native mods (docs/modding/src/how-to/native-mods.md): the mods turned on in its
//! folder against the ones its version was built with (`native-mods.json`, written by
//! `native_mods::build`). The Mods page shows the answer beside its Build button.
use crate::{backend, browser::java, native_mods};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A native mod: its id, its version and a digest of its files (None for a build from before
/// `native-mods.json` kept them).
pub type Mod = (String, String, Option<String>);

/// Whether an installed file (`installed::Entry::file`) is a native mod.
pub fn is_native_file(file: &str) -> bool {
    file.strip_prefix(native_mods::INSTALLED)
        .is_some_and(|rest| rest.starts_with('/') && rest.ends_with(".hmod"))
}

/// Where an instance's native mods stand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    /// No native mod is turned on: nothing to build.
    NoMods,
    /// The version it plays isn't a native build.
    NotBuilt,
    /// The version it plays is a native build, made with other mods than those turned on.
    Outdated,
    /// The version it plays was built with exactly these mods.
    UpToDate,
}

/// The state for the mods turned on, `enabled`, and those of the version played, `built` (None
/// when it is no native build). Order doesn't matter; a mod at another version, or with other
/// files at the same version (a reinstalled local `.hmod`), needs a build.
pub fn state(enabled: &[Mod], built: Option<&[Mod]>) -> State {
    if enabled.is_empty() {
        return State::NoMods;
    }
    let sorted = |mods: &[Mod]| {
        let mut v = mods.to_vec();
        v.sort();
        v.dedup();
        v
    };
    let same = |a: &Mod, b: &Mod| {
        a.0 == b.0 && a.1 == b.1 && (a.2.is_none() || b.2.is_none() || a.2 == b.2)
    };
    match built {
        None => State::NotBuilt,
        Some(built) => {
            let (built, enabled) = (sorted(built), sorted(enabled));
            if built.len() == enabled.len() && built.iter().zip(&enabled).all(|(a, b)| same(a, b)) {
                State::UpToDate
            } else {
                State::Outdated
            }
        }
    }
}

/// A `.hmod`'s digest as a build records it: its files without the uses table, which the
/// mod tool packs beside the source but the build's own digest of the copied source never holds
/// (else every mod packed with a uses table read Needs rebuild after each build).
pub(crate) fn archive_digest<'a>(files: impl Iterator<Item = (&'a str, &'a [u8])>) -> String {
    use horizon_platform::mod_package::mod_surface::uses::USES_FILE;
    native_mods::digest(files.filter(|(name, _)| *name != USES_FILE))
}

/// The base version to play instead of the native build `resolved` (whose record gives
/// `base`), for a caller that has checked no native mod is turned on any more: a mod deleted
/// or turned off since the build is still compiled into that build, so playing it would run
/// the mod and announce it to a server, which then refuses the join. The base stands only
/// when it is installed; otherwise the resolved version stands, as it does for a version
/// that is no native build.
pub fn unmodded_base<'a>(
    resolved: &'a str,
    base: Option<&'a str>,
    installed: &[String],
) -> &'a str {
    match base {
        Some(base) if base != resolved && installed.iter().any(|tag| tag == base) => base,
        _ => resolved,
    }
}

/// The mods turned on that the played build doesn't have as they are now: each one's own "Needs
/// build" on the Mods tab, so changing one mod never marks the others. Every one when the
/// version played is no native build.
pub fn unbuilt(enabled: &[Mod], built: Option<&[Mod]>) -> Vec<String> {
    let same = |a: &Mod, b: &Mod| {
        a.0 == b.0 && a.1 == b.1 && (a.2.is_none() || b.2.is_none() || a.2 == b.2)
    };
    enabled
        .iter()
        .filter(|m| !built.is_some_and(|built| built.iter().any(|b| same(m, b))))
        .map(|m| m.0.clone())
        .collect()
}

/// What a native build was made from, as the Mods page and the instance list show it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Build {
    /// The release or Nightly it was built on (`native_mods::About::base`).
    pub base: String,
    /// The Horizon commit it compiled.
    pub horizon: String,
    /// The mods whose pin made it compile `horizon` rather than `base`'s own commit.
    pub pinned_by: Vec<String>,
    /// It compiled another commit than its Nightly's, with no record of why: built before the
    /// launcher kept which mods pinned it ([`pinning`] reads them from the instance's mods).
    pub pinned_unknown: bool,
    /// The mods turned on that it was built without, and why.
    pub left_out: Vec<native_mods::LeftOut>,
}

impl Build {
    /// Installed native build `version`'s, from its `native-mods.json`; None for another version.
    pub fn read(version: &str) -> Option<Build> {
        Some(Build::of(native_mods::about(version)?))
    }

    /// What build record `about` says.
    fn of(about: native_mods::About) -> Build {
        // The fork's manifest pins the exact Horizon commit, so a build is never on a commit
        // its mods did not name: nothing is unknown and no pin list is recorded.
        Build {
            pinned_unknown: false,
            base: about.base,
            horizon: about.horizon,
            pinned_by: Vec::new(),
            left_out: about.left_out,
        }
    }

    /// The Horizon it was built on, as a player reads it (`horizon_label`).
    pub fn horizon(&self) -> String {
        horizon_label(&self.base)
    }

    /// The same, short enough for the instance list: `Nightly 10-28`.
    pub fn horizon_short(&self) -> String {
        match crate::nightly::date_of(&self.base) {
            Some(date) => format!("Nightly {}", &date[5..]),
            None => crate::nightly::short_commit(&self.base),
        }
    }
}

/// A release or Nightly as a player reads it beside "Horizon": `v0.2.93` as it is,
/// `nightly-2026-10-29-4baa571` as `Nightly 2026-10-29`.
pub fn horizon_label(version: &str) -> String {
    match crate::nightly::date_of(version) {
        Some(date) => format!("Nightly {date}"),
        None => crate::nightly::short_commit(version),
    }
}

/// The digest a consent for the native mod in the `.hmod` at `path` binds to: the same digest
/// [`enabled`] computes for it turned on, so one recorded at install time is the one a later
/// build checks. `None` when the file can't be read as a native mod, which no consent can cover.
pub fn digest_of_archive(path: &Path) -> Option<String> {
    use horizon_platform::mod_package::manifest::Rules;
    let bundle =
        horizon_platform::mod_package::index::native::Bundle::read_with(path, Rules::Built).ok()?;
    Some(archive_digest(
        bundle.files.iter().map(|(n, d)| (n.as_str(), d.as_slice())),
    ))
}

/// The digest a consent for native mod `id` in game folder `home` binds to, from its installed
/// `.hmod` whether turned on or off. `None` when no readable native mod has that id there.
pub fn digest_of_mod(home: &Path, id: &str) -> Option<String> {
    use horizon_platform::mod_package::manifest::Rules;
    hmods(home).into_iter().find_map(|path| {
        let bundle =
            horizon_platform::mod_package::index::native::Bundle::read_with(&path, Rules::Built)
                .ok()?;
        (bundle.manifest.id == id)
            .then(|| archive_digest(bundle.files.iter().map(|(n, d)| (n.as_str(), d.as_slice()))))
    })
}

/// The mods a consent check for game folder `home` decides on: each native mod turned on as
/// (`id`, digest), where a mod that can't be read has no digest and so can never match a
/// recorded consent.
pub fn enabled_consents(home: &Path) -> Vec<(String, Option<String>)> {
    enabled(home)
        .into_iter()
        .map(|(id, _, digest)| (id, digest))
        .collect()
}

/// The one-time migration from the global native permission to per-mod consent: the native
/// mods turned on in every instance and registry pack profile right now are grandfathered,
/// recorded as consented as they stand, when that permission was already granted. Runs once
/// (`native_consents_migrated`); true when `settings` changed and the caller should save.
/// A mod turned on afterwards — a pack installing one, say — is not grandfathered, because
/// the migration already ran before it arrived.
pub fn migrate_native_consents(settings: &mut backend::Settings) -> bool {
    if settings.native_consents_migrated {
        return false;
    }
    let mut homes: Vec<PathBuf> = crate::instances::list()
        .into_iter()
        .map(|instance| instance.home)
        .collect();
    homes.extend(
        crate::browser::horizon::pack::list()
            .into_iter()
            .map(|installed| crate::browser::horizon::pack::home(&installed.work)),
    );
    let mods: Vec<(String, String)> = homes
        .iter()
        .flat_map(|home| enabled_consents(home))
        .filter_map(|(id, digest)| digest.map(|digest| (id, digest)))
        .collect();
    settings.grandfather_native_mods(&mods);
    true
}

/// [`migrate_native_consents`] on the saved settings, saving when it changed: for the paths
/// that never hold a `Settings` in memory (a pack install, the command line). A failed save
/// is reported, not swallowed: the disk would still say the migration never ran, so a later
/// run would grandfather mods turned on since, which nobody consented to.
pub fn migrate_native_consents_on_disk() -> Result<(), String> {
    let mut settings = backend::Settings::load();
    if migrate_native_consents(&mut settings) {
        settings.save()?;
    }
    Ok(())
}

/// The native mods turned on in game folder `home` whose files cannot be read as a native
/// mod, so no consent can be recorded for them: they are reported for repair or removal,
/// never asked about.
pub fn unreadable_enabled(home: &Path) -> Vec<String> {
    enabled_consents(home)
        .into_iter()
        .filter(|(_, digest)| digest.is_none())
        .map(|(id, _)| id)
        .collect()
}

/// The native mods turned on in game folder `home` that `settings` holds no consent for as
/// they now stand (see [`enabled_consents`]).
pub fn unconsented_enabled(settings: &backend::Settings, home: &Path) -> Vec<String> {
    enabled_consents(home)
        .into_iter()
        .filter(|(id, digest)| {
            digest
                .as_deref()
                .is_none_or(|digest| !settings.native_mod_consented(id, digest))
        })
        .map(|(id, _)| id)
        .collect()
}

/// The native mods turned on in game folder `home`, read from their `.hmod`s as a build that
/// holds them reads them ([`Rules::Built`](horizon_platform::mod_package::manifest::Rules::Built)):
/// a mod an older build compiled still matches that build; a new build checks it under every
/// rule. One that can't be read always counts, with its file name and no version, so it needs a
/// build (which says why): the on/off list is keyed by the manifest id, which an unreadable file can't give. One that
/// declares the removed `[[inject]]` gives its id ([`retired_inject`]) and counts only when on. One
/// in the format from before the SDK never counts: no build can take it
/// (`native_mods::stage_installed`).
fn enabled_entries(home: &Path) -> Vec<(Mod, String)> {
    // The home page asks on every frame (`developer_offline::selected` resolves the selected
    // instance's version when developer-offline is opted in, which asks whether any native mod
    // is on). Reading and hashing every bundle each time made the window slower with each native
    // mod installed (8 fps with nine),
    // so the answer is kept while what it was read from stays the same ([`fingerprint`]).
    type Memo = Vec<(PathBuf, String, Vec<(Mod, String)>)>;
    static MEMO: Mutex<Memo> = Mutex::new(Vec::new());
    let memo = || MEMO.lock().unwrap_or_else(PoisonError::into_inner);
    // One read of the on/off list for both the key and the answer, so they describe one state.
    // On the window's thread the key's files are the ones a worker last read
    // ([`files_fingerprint`]), which may be from before the list changed: the list read here goes
    // in the key too, so an answer is never kept under another list's key.
    let list = java::mods_list(home);
    let files = if draws() {
        files_fingerprint(home)
    } else {
        files_fingerprint_with(home, &list)
    };
    let key = format!("{}\n{list}", fingerprint_of(home, None, &files));
    if let Some((.., entries)) = memo().iter().find(|(h, k, _)| h == home && *k == key) {
        return entries.clone();
    }
    let (entries, opened) = read_enabled(home, &list);
    // A bundle that couldn't be opened may open later with the same size and time; one just
    // written may be written again within its time's resolution. Either is read again next time.
    if opened && settled(home) {
        let mut memo = memo();
        memo.retain(|(h, ..)| h != home);
        memo.push((home.to_path_buf(), key, entries.clone()));
    }
    entries
}

/// Whether every bundle in `home` was last written long enough ago that a change to it shows
/// in its time: one just written may be written again within the time's resolution, keeping its
/// size and time, so [`enabled_entries`] reads it again instead of keeping what it read.
fn settled(home: &Path) -> bool {
    let Some(before) = std::time::SystemTime::now().checked_sub(std::time::Duration::from_secs(2))
    else {
        return false;
    };
    hmods(home).iter().all(|path| {
        fs::metadata(path)
            .and_then(|m| m.modified())
            .is_ok_and(|time| time < before)
    })
}

/// [`enabled_entries`] read from the bundles, with `list` as the on/off list; and whether every
/// bundle could be opened. One that opens but can't be read says so by its contents, which
/// change its size or time when they change; one that can't be opened may open next time.
fn read_enabled(home: &Path, list: &str) -> (Vec<(Mod, String)>, bool) {
    let mut out = Vec::new();
    let mut opened = true;
    for path in hmods(home) {
        use horizon_platform::mod_package::{index::native::Bundle, manifest::Rules};
        match Bundle::read_with(&path, Rules::Built) {
            Ok(b) => {
                if java::is_enabled_in(list, &b.manifest.id) {
                    let digest =
                        archive_digest(b.files.iter().map(|(n, d)| (n.as_str(), d.as_slice())));
                    let name = if b.manifest.name.trim().is_empty() {
                        b.manifest.id.clone()
                    } else {
                        b.manifest.name.trim().to_owned()
                    };
                    out.push(((b.manifest.id, b.manifest.version, Some(digest)), name));
                }
            }
            Err(_) if fs::File::open(&path).is_err() => {
                opened = false;
                let id = stem(&path);
                out.push(((id.clone(), String::new(), None), id));
            }
            Err(_) if legacy_format(&path) => {}
            Err(_) => match retired_inject(&path) {
                Some(id) if java::is_enabled_in(list, &id) => {
                    out.push(((id.clone(), String::new(), None), id));
                }
                Some(_) => {}
                None => {
                    let id = stem(&path);
                    out.push(((id.clone(), String::new(), None), id));
                }
            },
        }
    }
    (out, opened)
}

/// [`enabled`]'s mods without their names: see [`enabled_entries`].
pub fn enabled(home: &Path) -> Vec<Mod> {
    enabled_entries(home)
        .into_iter()
        .map(|(entry, _)| entry)
        .collect()
}

/// The native mods turned on in game folder `home` as `(id, display_name)` pairs.
/// Uses each readable manifest's `name` when non-empty, falling back to its `id`.
pub fn enabled_names(home: &Path) -> Vec<(String, String)> {
    enabled_entries(home)
        .into_iter()
        .map(|((id, _, _), name)| (id, name))
        .collect()
}

/// The native mods turned on in game folder `home` that pin Horizon commit `revision`.
pub fn pinning(home: &Path, revision: &str) -> Vec<String> {
    bundles_on(home)
        .into_iter()
        .filter(|b| b.manifest.native.as_ref().expect("native bundle").horizon == revision)
        .map(|b| b.manifest.id)
        .collect()
}

/// The readable native mods turned on in game folder `home`.
pub fn bundles_on(home: &Path) -> Vec<horizon_platform::mod_package::index::native::Bundle> {
    hmods(home)
        .into_iter()
        .filter_map(|path| horizon_platform::mod_package::index::native::Bundle::read(&path).ok())
        .filter(|b| java::is_enabled(home, &b.manifest.id))
        .collect()
}

/// Paths declared by a code package, in manifest order.
pub fn declared_internals(manifest: &horizon_platform::mod_package::Manifest) -> Vec<String> {
    manifest
        .internals
        .iter()
        .map(|entry| entry.path.clone())
        .collect()
}

/// A native file not tracked by the registry/browser, including GitHub installs.
#[derive(Clone)]
pub struct Installed {
    pub file: String,
    pub id: String,
    pub name: String,
    pub version: String,
    pub internals: Vec<String>,
    pub origin: Option<crate::github_mods::Origin>,
    /// The validated package icon, or the package error (the file remains removable).
    pub icon: Result<Option<Arc<horizon_platform::mod_package::icon::Icon>>, String>,
    /// Whether its row may switch `mod.<id>`. Not when the manifest can't be read (the id is
    /// only the file name), nor for a `horizon-mods/` copy whose id another mod has: either
    /// would switch that other mod. The file stays removable.
    pub switch: bool,
    /// Whether it is a native mod in the format from before the `.hmod` SDK
    /// ([`legacy_format`]): it stays installed but no build takes it.
    pub legacy: bool,
    /// Whether it declares the removed `[[inject]]` ([`retired_inject`]): its id comes from its
    /// manifest, but no build takes it.
    pub inject: bool,
}

impl Installed {
    /// A `.hnmod` launchers before 0.2.70 installed (#17934). It can't load: its row offers only
    /// Remove, since its on/off key is its file name and could switch an installed mod of that id.
    pub fn retired(&self) -> bool {
        self.file.ends_with(".hnmod")
    }

    /// Whether it is a retired `[[inject]]` file whose id another mod has: its row has no switch,
    /// and removing it leaves `mod.<id>` to that other mod.
    pub fn shares_id(&self) -> bool {
        self.inject && !self.switch
    }

    /// Why the file can't load, shown instead of where it came from.
    pub fn note(&self) -> Option<&'static str> {
        if self.retired() {
            return Some(crate::i18n::tr(
                "Old format (.hnmod): ask its author to republish it as .hmod",
            ));
        }
        if self.shares_id() {
            return Some(crate::i18n::tr(
                "Uses the removed [[inject]] and shares its id with another mod: remove this file.",
            ));
        }
        self.legacy.then(legacy_note)
    }

    /// Whether the file is in `horizon-native-mods/`; one in `horizon-mods/` is a wasm or
    /// content mod, which needs no build and no native permission.
    pub fn native(&self) -> bool {
        self.file
            .strip_prefix(native_mods::INSTALLED)
            .is_some_and(|rest| rest.starts_with('/'))
    }

    /// Display name from the package manifest, falling back to `id`.
    pub fn display_name(&self) -> &str {
        if self.name.trim().is_empty() {
            &self.id
        } else {
            &self.name
        }
    }
}

/// Whether `files` hold a native mod the build card is for; a retired file is not one.
pub fn asks_for_build<'a>(files: impl IntoIterator<Item = &'a Installed>) -> bool {
    files
        .into_iter()
        .any(|file| file.native() && !file.retired() && !file.legacy)
}

/// Whether the native `.hmod` at `path` is in the format from before the `.hmod` SDK.
pub fn legacy_format(path: &Path) -> bool {
    horizon_platform::mod_package::index::native::legacy_format(path)
}

/// The manifest id of the `.hmod` at `path` when it declares the removed `[[inject]]`.
pub fn retired_inject(path: &Path) -> Option<String> {
    horizon_platform::mod_package::index::native::retired_inject(path)
}

/// Whether the browser-tracked `file` (relative to the game folder `home`) is a native mod that
/// asks for a build: a native `.hmod` not in the format from before the SDK. Reads the archive.
pub fn tracked_asks_for_build(home: &Path, file: &str) -> bool {
    is_native_file(file) && !legacy_format(&home.join(file))
}

/// What the Mods page says of a native mod in the format from before the `.hmod` SDK.
pub fn legacy_note() -> &'static str {
    crate::i18n::tr(
        "Made for the old native mod format: Play leaves it out. It needs a version made for the new SDK.",
    )
}

/// Discover the actual files, not just GitHub sidecars. Registry files already have a row.
/// Besides native files, an `.hmod` copied by hand into `horizon-mods/` is listed too (#18301).
pub fn untracked(home: &Path) -> Vec<Installed> {
    untracked_reporting(home, |_| {})
}

/// Reports names as packages are read. Switches are settled after all ids are known.
pub fn untracked_reporting(home: &Path, mut found: impl FnMut(&str)) -> Vec<Installed> {
    let tracked = match crate::browser::installed::Installed::load(home) {
        Ok(list) => list,
        Err(e) => {
            eprintln!("{e}");
            return Vec::new();
        }
    };
    let native = listed(home)
        .into_iter()
        .map(|path| (native_mods::INSTALLED, path));
    let wasm = wasm_hmods(home)
        .into_iter()
        .map(|path| (horizon_platform::mod_package::mod_list::DIR, path));
    // A tracked `ruby.hmod` renamed `Ruby.hmod` on a folder that ignores case is still that file:
    // both names resolve to the same entry. On a case-sensitive one they stay two files.
    let tracked_paths: Vec<_> = tracked
        .entries
        .iter()
        .map(|e| (e.file.as_str(), fs::canonicalize(home.join(&e.file)).ok()))
        .collect();
    let mut rows: Vec<Installed> = native
        .chain(wasm)
        .filter_map(|(folder, path)| {
            let file = format!("{folder}/{}", path.file_name()?.to_str()?);
            let canonical = fs::canonicalize(&path).ok();
            let is_tracked = tracked_paths
                .iter()
                .any(|(f, c)| *f == file || (c.is_some() && *c == canonical));
            if !path.is_file() || is_tracked {
                return None;
            }
            let package = horizon_platform::mod_package::manifest::Package::read(&path);
            // A package refused for the removed `[[inject]]` still names its id, so its row can
            // switch it off, as the build's refusal says to.
            let retired = package.is_err().then(|| retired_inject(&path)).flatten();
            let (id, name, version) = package
                .as_ref()
                .map(|p| {
                    (
                        p.manifest.id.clone(),
                        p.manifest.name.clone(),
                        p.manifest.version.clone(),
                    )
                })
                .unwrap_or_else(|_| {
                    (
                        retired.clone().unwrap_or_else(|| stem(&path)),
                        String::new(),
                        String::new(),
                    )
                });
            // A GitHub install's Remove deletes `<id>.hmod`: an old `.hnmod` is removed as a file.
            // GitHub installs only go into the native folder.
            let hmod = path.extension().is_some_and(|e| e == "hmod");
            let github = folder == native_mods::INSTALLED;
            let origin = (github && hmod && path.file_stem()?.to_str()? == id)
                .then(|| crate::github_mods::origin(home, &id))
                .flatten();
            let internals = package
                .as_ref()
                .map(|p| declared_internals(&p.manifest))
                .unwrap_or_default();
            Some(Installed {
                file,
                id,
                name,
                version,
                internals,
                origin,
                // A retired `.hnmod` never switches the live mod, even when the archive reads.
                switch: hmod && (package.is_ok() || retired.is_some()),
                legacy: github && package.is_err() && legacy_format(&path),
                inject: retired.is_some(),
                icon: package.map(|p| p.icon.map(Arc::new)),
            })
        })
        .inspect(|row| found(&row.id))
        .collect();
    let tracked_ids: Vec<&str> = tracked
        .entries
        .iter()
        .filter_map(crate::browser::horizon::mod_id)
        .collect();
    // Only ids read from a manifest: an unreadable file's name says nothing about its id.
    let ids: Vec<Option<String>> = rows
        .iter()
        .map(|r| r.switch.then(|| r.id.clone()))
        .collect();
    for (i, row) in rows.iter_mut().enumerate() {
        let shared = tracked_ids.contains(&row.id.as_str())
            || ids
                .iter()
                .enumerate()
                .any(|(j, id)| j != i && id.as_ref() == Some(&row.id));
        // A retired `[[inject]]` file beside its replacement would switch the replacement too.
        if (!row.native() || row.inject) && shared {
            row.switch = false;
        }
    }
    rows
}

/// The mods installed version `version` was built with, or None when it isn't a native build
/// (or its `native-mods.json` can't be read: the Mods page then offers Build).
pub fn built(version: &str) -> Option<Vec<Mod>> {
    Some(parse_built(&record(version)?))
}

/// Native build `version`'s `native-mods.json`.
fn record(version: &str) -> Option<serde_json::Value> {
    if !native_mods::is_native(version) {
        return None;
    }
    let path = backend::version_dir(version).join("native-mods.json");
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// The profile native build `version` was built with (`native-mods.json`'s `profile`).
pub fn built_profile(version: &str) -> Option<native_mods::Profile> {
    serde_json::from_value(record(version)?.get("profile")?.clone()).ok()
}

/// `state`, once the mode counts: a build made in another mode than `chosen` is not this mode's
/// build, so it needs its own.
pub fn in_mode(
    state: State,
    built: Option<native_mods::Profile>,
    chosen: native_mods::Profile,
) -> State {
    if state == State::UpToDate && built != Some(chosen) {
        State::Outdated
    } else {
        state
    }
}

/// The mods a build tried: both those it holds and those it left out.
fn parse_built(about: &serde_json::Value) -> Vec<Mod> {
    let mods = about["mods"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let left_out = about["left_out"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    mods.iter()
        .chain(left_out)
        .filter_map(|m| {
            Some((
                m["id"].as_str()?.into(),
                m["version"].as_str()?.into(),
                m["sha256"].as_str().map(String::from),
            ))
        })
        .collect()
}

/// What [`state`] depends on: the folder, the version, the on/off list and each `.hmod`'s size
/// and time ([`files_fingerprint`]). The Mods page reads the mods again when it changes.
pub fn fingerprint(home: &Path, version: Option<&str>) -> String {
    fingerprint_of(home, version, &files_fingerprint(home))
}

/// [`fingerprint`] with `files` as its files' part.
fn fingerprint_of(home: &Path, version: Option<&str>, files: &str) -> String {
    format!("{}\n{version:?}\n{files}", home.display())
}

thread_local! {
    /// Whether this thread draws the window ([`draws_here`]).
    static DRAWS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Marks the calling thread as the one that draws the window: there [`files_fingerprint`] gives
/// what a worker last read instead of reading the disk.
pub fn draws_here() {
    DRAWS.with(|draws| draws.set(true));
}

fn draws() -> bool {
    DRAWS.with(std::cell::Cell::get)
}

/// How long the window takes a folder's files as read before a worker reads them again.
const FRESH: Duration = Duration::from_millis(250);

/// A folder's files' part as last read for the window's thread.
struct FilesRead {
    home: PathBuf,
    files: String,
    /// When the read that gave `files` began.
    at: Instant,
    /// Whether a worker reads the folder now.
    reading: bool,
    /// Whether the window asked since that read began: [`refresh`] reads the folder again.
    asked: bool,
}

static FILES_READ: Mutex<Vec<FilesRead>> = Mutex::new(Vec::new());

/// How many times a worker found a folder's files changed ([`answers`]).
static ANSWERS: AtomicU64 = AtomicU64::new(0);

/// Counts the changes workers found in the files the window was given: when it changes, the
/// window draws again with the new files.
pub fn answers() -> u64 {
    ANSWERS.load(Ordering::Acquire)
}

/// The part of [`fingerprint`] read from `home`'s files: the on/off list and each native mod's,
/// its origin's and `mod-browser.json`'s size and time. That is a read per file, and the window
/// asks several times a frame, so on its thread the answer is the one last read, read again by a
/// worker once [`FRESH`] has passed ([`refresh`]); a change counts in [`answers`] (#25505). Only
/// a folder's first ask reads on the window's thread.
pub fn files_fingerprint(home: &Path) -> String {
    if !draws() {
        return files_fingerprint_with(home, &java::mods_list(home));
    }
    if let Some(read) = files_read().iter_mut().find(|read| read.home == home) {
        read.asked = true;
        read_again(read);
        return read.files.clone();
    }
    let at = Instant::now();
    let files = files_fingerprint_with(home, &java::mods_list(home));
    let read = FilesRead {
        home: home.to_path_buf(),
        files: files.clone(),
        at,
        reading: false,
        asked: false,
    };
    files_read().push(read);
    files
}

fn files_read() -> std::sync::MutexGuard<'static, Vec<FilesRead>> {
    FILES_READ.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads again, off the window's thread, the folders the window asked for since their last read
/// began, once [`FRESH`] has passed: a change made just after a read shows even if nothing draws
/// the window again meanwhile. The window calls it on its message timer.
pub fn refresh() {
    files_read().iter_mut().for_each(read_again);
}

/// Starts a worker reading `read`'s folder if the window asked for it, [`FRESH`] has passed and
/// none reads it now; a change counts in [`answers`].
fn read_again(read: &mut FilesRead) {
    if !read.asked || read.reading || read.at.elapsed() < FRESH {
        return;
    }
    (read.reading, read.asked) = (true, false);
    let home = read.home.clone();
    std::thread::spawn(move || {
        let at = Instant::now();
        let files = files_fingerprint_with(&home, &java::mods_list(&home));
        let mut reads = files_read();
        let Some(read) = reads.iter_mut().find(|read| read.home == home) else {
            return;
        };
        if read.files != files {
            read.files = files;
            ANSWERS.fetch_add(1, Ordering::Release);
        }
        (read.at, read.reading) = (at, false);
    });
}

/// [`files_fingerprint`] with `list` as the text of the on/off list.
fn files_fingerprint_with(home: &Path, list: &str) -> String {
    // The on/off list (`browser::java::is_enabled`).
    let mut out = list.to_owned();
    for path in listed(home)
        .into_iter()
        .chain(wasm_hmods(home))
        .flat_map(|p| [p.clone(), p.with_extension("origin.json")])
        .chain([home.join("mod-browser.json")])
    {
        let meta = fs::metadata(&path).ok();
        let time = meta.as_ref().and_then(|m| m.modified().ok());
        out += &format!("\n{} {:?} {time:?}", path.display(), meta.map(|m| m.len()));
    }
    out
}

fn wasm_hmods(home: &Path) -> Vec<std::path::PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(home.join(horizon_platform::mod_package::mod_list::DIR))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "hmod"))
        .collect();
    paths.sort();
    paths
}

fn hmods(home: &Path) -> Vec<std::path::PathBuf> {
    native_files(home, &["hmod"])
}

/// [`hmods`] and the `.hnmod`s launchers before 0.2.70 installed (#17934). Those can't be read
/// or built any more, but the Mods page lists them, with why, so they can be removed.
fn listed(home: &Path) -> Vec<std::path::PathBuf> {
    native_files(home, &["hmod", "hnmod"])
}

fn native_files(home: &Path, extensions: &[&str]) -> Vec<std::path::PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(home.join(native_mods::INSTALLED))
        .map(|dir| dir.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    paths.retain(|p| {
        p.extension()
            .is_some_and(|e| extensions.iter().any(|x| e == *x))
    });
    paths.sort();
    paths
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_uses_table_is_not_part_of_a_mods_digest() {
        let source = [("Cargo.toml", b"a".as_slice()), ("src/lib.rs", b"b")];
        let packed = [source[0], source[1], ("uses.json", b"{}".as_slice())];
        assert_eq!(
            archive_digest(packed.into_iter()),
            archive_digest(source.into_iter())
        );
        assert_eq!(
            archive_digest(source.into_iter()),
            native_mods::digest(source.into_iter())
        );
    }

    #[test]
    fn only_the_changed_mod_needs_a_build() {
        let m = |id: &str, v: &str, d: Option<&str>| (id.into(), v.into(), d.map(Into::into));
        let built = [m("ores", "1.0", Some("a")), m("maps", "2.0", Some("b"))];
        // `maps` updated, `ores` untouched, `tools` new: only the changed and new ones build.
        let enabled = [
            m("ores", "1.0", Some("a")),
            m("maps", "2.1", Some("c")),
            m("tools", "1.0", None),
        ];
        assert_eq!(unbuilt(&enabled, Some(&built)), ["maps", "tools"]);
        // Same version, other files (a reinstalled local `.hmod`): that one builds again.
        assert_eq!(
            unbuilt(&[m("ores", "1.0", Some("z"))], Some(&built)),
            ["ores"]
        );
        // An old record without digests still counts as built.
        assert!(unbuilt(
            &[m("ores", "1.0", Some("a"))],
            Some(&[m("ores", "1.0", None)])
        )
        .is_empty());
        assert_eq!(unbuilt(&enabled[..1], None), ["ores"]);
    }

    use super::*;

    fn m(id: &str, version: &str) -> Mod {
        (id.into(), version.into(), None)
    }

    fn d(id: &str, version: &str, digest: &str) -> Mod {
        (id.into(), version.into(), Some(digest.into()))
    }

    #[test]
    fn declared_paths_use_the_common_owner_for_both_code_targets() {
        let header = "id='owner'\nname='Owner'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\ninternals=[{path='Game',hash='game'},{path='Game::world',kind='field',hash='world'}]\n";
        for target in [
            format!(
                "[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
                "a".repeat(40),
                "b".repeat(40)
            ),
            format!("[wasm]\nsha512='{}'\ntoolchain='1.99.1'\n", "0".repeat(128)),
        ] {
            let manifest =
                horizon_platform::mod_package::Manifest::parse(&format!("{header}{target}"))
                    .unwrap();
            assert_eq!(declared_internals(&manifest), ["Game", "Game::world"]);
        }
    }

    #[test]
    fn wasm_package_changes_invalidate_the_build_view_cache() {
        let home = std::env::temp_dir().join(format!("wasm-build-view-{}", std::process::id()));
        fs::create_dir_all(home.join(horizon_platform::mod_package::mod_list::DIR)).unwrap();
        let package = home
            .join(horizon_platform::mod_package::mod_list::DIR)
            .join("example.hmod");
        fs::write(&package, b"a").unwrap();
        let before = fingerprint(&home, None);
        fs::write(&package, b"ab").unwrap();
        // Package changes must re-read the manifest to notice added or removed listeners.
        assert_ne!(
            before,
            fingerprint(&home, None),
            "wasm packages invalidate the selection cache"
        );
        let native = home.join(native_mods::INSTALLED);
        fs::create_dir_all(&native).unwrap();
        fs::write(native.join("example.hmod"), b"a").unwrap();
        assert_ne!(
            before,
            fingerprint(&home, None),
            "a native package is a build input"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn an_enabled_wasm_mod_needs_no_native_build() {
        let home = tempfile::tempdir().unwrap();
        let folder = home
            .path()
            .join(horizon_platform::mod_package::mod_list::DIR);
        fs::create_dir_all(&folder).unwrap();
        // A shared wasm member with the required three exports.
        let mut module = b"\0asm\x01\0\0\0".to_vec();
        let mut section = |id: u8, bytes: &[u8]| {
            module.extend([id, bytes.len() as u8]);
            module.extend(bytes);
        };
        section(0, b"\x08dylink.0\x01\x04\0\0\0\0");
        section(1, &[1, 0x60, 0, 0]);
        section(3, &[1, 0]);
        let mut exports = vec![3];
        for name in ["horizon_layout", "horizon_in", "horizon_hook"] {
            exports.push(name.len() as u8);
            exports.extend(name.as_bytes());
            exports.extend([0, 0]);
        }
        section(7, &exports);
        section(10, &[1, 2, 0, 0x0b]);
        let manifest = format!("id='wasm_test'\nname='Wasm test'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\n[wasm]\nsha512='{}'\ntoolchain='1.99.1'\nbuilt_with='selection fixture'\n", horizon_platform::mod_package::manifest::sha512_of(&module));
        let bytes = horizon_platform::mod_package::Package::write_files(
            &manifest,
            &[("mod.wasm", &module)],
        )
        .unwrap();
        fs::write(folder.join("test.hmod"), bytes).unwrap();
        java::set_enabled(home.path(), "wasm_test", true).unwrap();
        assert!(enabled(home.path()).is_empty());
    }

    /// Writes native mod `memo` at `version` to `path`, last written at `time`.
    fn write_memo_bundle(path: &Path, version: &str, time: std::time::SystemTime) {
        use std::io::Write;
        let pin = "a".repeat(40);
        let file = fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(&file);
        let manifest = format!(
            "id = 'memo'\nname = 'memo'\nversion = '{version}'\napi = '0.2'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n"
        );
        for (name, bytes) in [
            ("horizon-mod.toml", manifest.as_str()),
            ("Cargo.toml", "[package]\nname = 'memo'\nversion = '1'\n"),
            ("src/lib.rs", "pub fn hooks() {}\n"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        file.set_modified(time).unwrap();
    }

    /// The window's thread keys the mods it turned on by its last read of the folder, which may
    /// be from before the on/off list changed: the answer read for the new list is never given
    /// for the old one, on any thread.
    #[test]
    fn a_mod_turned_on_and_off_again_is_off_on_every_thread() {
        use std::time::{Duration, SystemTime};
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().to_path_buf();
        fs::create_dir_all(home.join(native_mods::INSTALLED)).unwrap();
        let path = home.join(native_mods::INSTALLED).join("memo.hmod");
        write_memo_bundle(&path, "1.0", SystemTime::now() - Duration::from_secs(60));
        let on = |home: &Path| enabled(home).len();
        std::thread::spawn({
            let home = home.clone();
            move || {
                draws_here();
                files_fingerprint(&home);
                java::set_enabled(&home, "memo", true).unwrap();
                assert_eq!(on(&home), 1, "turned on");
                java::set_enabled(&home, "memo", false).unwrap();
                assert_eq!(on(&home), 0, "turned off again, on the window's thread");
            }
        })
        .join()
        .unwrap();
        assert_eq!(on(&home), 0, "turned off again, on another thread");
    }

    #[test]
    fn enabled_reads_again_whatever_changed_since() {
        use std::time::{Duration, SystemTime};
        let home = std::env::temp_dir().join(format!("native-memo-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join(native_mods::INSTALLED)).unwrap();
        let path = home.join(native_mods::INSTALLED).join("memo.hmod");
        // Every version has the same length, so only the file's time can tell them apart.
        let write = |version: &str, time: SystemTime| write_memo_bundle(&path, version, time);
        let versions = || -> Vec<String> { enabled(&home).into_iter().map(|m| m.1).collect() };
        let old = SystemTime::now() - Duration::from_secs(60);
        write("1.1", old);
        java::set_enabled(&home, "memo", true).unwrap();
        assert_eq!(versions(), ["1.1"]);
        assert_eq!(versions(), ["1.1"], "asked again, the same answer");
        java::set_enabled(&home, "memo", false).unwrap();
        assert!(versions().is_empty(), "turned off");
        java::set_enabled(&home, "memo", true).unwrap();
        write("1.2", old - Duration::from_secs(60));
        assert_eq!(
            versions(),
            ["1.2"],
            "replaced with an older file of the same size"
        );
        // Written now, then again within the same time: read each time, never kept.
        let now = SystemTime::now();
        write("1.3", now);
        assert_eq!(versions(), ["1.3"]);
        write("1.4", now);
        assert_eq!(versions(), ["1.4"], "a file just written is read again");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn github_and_local_files_are_listed_once_and_drive_build_state() {
        use crate::browser::{installed, Kind, SourceId};
        use std::io::Write;
        let home = std::env::temp_dir().join(format!("native-list-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join(native_mods::INSTALLED)).unwrap();
        let pin = "a".repeat(40);
        for (file, id) in [
            ("registry", "registry"),
            ("github", "github"),
            ("renamed", "local"),
        ] {
            let path = home
                .join(native_mods::INSTALLED)
                .join(format!("{file}.hmod"));
            let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
            let manifest = format!(
                "id = '{id}'\nname = '{id}'\nversion = '1.2'\napi = '0.2'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n"
            );
            for (name, bytes) in [
                ("horizon-mod.toml", manifest.as_str()),
                (
                    "Cargo.toml",
                    "[package]\nname = 'unrelated'\nversion = '9'\n",
                ),
                ("src/lib.rs", "pub fn hooks() {}\n"),
            ] {
                zip.start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(bytes.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        let record = crate::github_mods::Origin {
            id: "github".into(),
            version: "1.2".into(),
            owner: "example".into(),
            repo: "mods".into(),
            tag: None,
            commit: pin,
            asset: None,
            sha256: "ab".repeat(32),
        };
        fs::write(
            home.join(native_mods::INSTALLED).join("github.origin.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        installed::Installed {
            entries: vec![installed::Entry {
                source: SourceId::Horizon,
                project: "registry".into(),
                slug: "registry".into(),
                title: "Registry mod".into(),
                kind: Kind::Mod,
                version: "1.2".into(),
                number: "1.2".into(),
                file: format!("{}/registry.hmod", native_mods::INSTALLED),
                checksum: String::new(),
                page: String::new(),
                dependency: false,
                verdict: None,
                skipped: vec![],
                namespaces: vec![],
                required_deps: vec![],
                pinned_deps: Default::default(),
            }],
        }
        .save(&home)
        .unwrap();
        let files = untracked(&home);
        let seen: Vec<_> = files
            .iter()
            .map(|m| (m.id.as_str(), m.version.as_str(), m.origin.is_some()))
            .collect();
        assert_eq!(seen, [("github", "1.2", true), ("local", "1.2", false)]);
        assert!(files.iter().all(|m| matches!(&m.icon, Ok(None))));
        for id in ["registry", "github", "local"] {
            java::set_enabled(&home, id, true).unwrap();
        }
        assert_eq!(state(&enabled(&home), None), State::NotBuilt);
        let mut pins = pinning(&home, &"a".repeat(40));
        pins.sort();
        assert_eq!(
            pins,
            ["github", "local", "registry"],
            "fit reads the enabled flat packages, including a renamed local file"
        );
        assert!(pinning(&home, &"b".repeat(40)).is_empty());
        for id in ["registry", "github", "local"] {
            java::set_enabled(&home, id, false).unwrap();
        }
        assert_eq!(state(&enabled(&home), None), State::NoMods);
        assert!(
            bundles_on(&home).is_empty(),
            "disabled packages pin nothing"
        );
        assert_eq!(
            untracked(&home).len(),
            2,
            "disabled mods remain in the list"
        );
        let before = fingerprint(&home, None);
        fs::remove_file(home.join(&files[0].file)).unwrap();
        assert_ne!(before, fingerprint(&home, None));
        assert_eq!(
            untracked(&home).len(),
            1,
            "a stale origin is not an installed mod"
        );
        fs::write(
            home.join(native_mods::INSTALLED).join("broken.hmod"),
            b"broken",
        )
        .unwrap();
        let files = untracked(&home);
        assert_eq!(
            files[0].id, "broken",
            "unreadable files can still be removed"
        );
        assert!(files[0].icon.is_err(), "a refusal is not an absent icon");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn an_unreadable_copy_has_no_switch_and_a_renamed_tracked_file_no_second_row() {
        use crate::browser::installed;
        use std::io::Write;
        let home = tempfile::tempdir().unwrap();
        let folder = home
            .path()
            .join(horizon_platform::mod_package::mod_list::DIR);
        fs::create_dir_all(&folder).unwrap();
        // Its id would be only its file name, which could be another mod's.
        fs::write(folder.join("ruby.hmod"), b"corrupt").unwrap();
        fs::write(folder.join("Gem.hmod"), b"corrupt").unwrap();
        // A valid copy whose id is the corrupt file's name keeps its switch.
        let mut zip = zip::ZipWriter::new(fs::File::create(folder.join("my-build.hmod")).unwrap());
        zip.start_file("horizon-mod.toml", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(
            b"id = 'ruby'
name = 'Ruby'
version = '1'
api = '0.2'
capabilities = ['registries']
",
        )
        .unwrap();
        zip.finish().unwrap();
        let entry: installed::Entry = serde_json::from_value(serde_json::json!({"source":"horizon","project":"gem","slug":"gem","title":"Gem","kind":"mod","version":"1","number":"1","file":"horizon-mods/gem.hmod","checksum":"","page":""})).unwrap();
        installed::Installed {
            entries: vec![entry],
        }
        .save(home.path())
        .unwrap();
        let files = untracked(home.path());
        let seen: Vec<_> = files.iter().map(|f| (f.file.as_str(), f.switch)).collect();
        // A folder that ignores case: `Gem.hmod` is the tracked `gem.hmod` renamed, not a second
        // mod. A case-sensitive one holds two files.
        let renamed = folder.join("gem.hmod").exists();
        let mut expected = vec![
            ("horizon-mods/my-build.hmod", true),
            ("horizon-mods/ruby.hmod", false),
        ];
        if !renamed {
            expected.insert(0, ("horizon-mods/Gem.hmod", false));
        }
        assert_eq!(seen, expected);
    }

    /// The window's thread gets a folder's files as last read and never reads them again itself:
    /// a change shows once a worker has read it, from the window's timer alone, and counts as an
    /// answer (#25505).
    #[test]
    fn the_window_sees_a_changed_folder_after_a_worker_read_it() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().to_path_buf();
        let folder = home.join(native_mods::INSTALLED);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("first.hmod"), b"one").unwrap();
        std::thread::spawn(move || {
            draws_here();
            let before = files_fingerprint(&home);
            let answers_before = answers();
            fs::write(folder.join("second.hmod"), b"two").unwrap();
            assert_eq!(
                files_fingerprint(&home),
                before,
                "read again on the window's thread"
            );
            // Nothing asks again: the message timer alone reads the change.
            let kept = || {
                let reads = files_read();
                let read = reads.iter().find(|read| read.home == home).unwrap();
                read.files.clone()
            };
            let deadline = Instant::now() + Duration::from_secs(10);
            while kept() == before {
                assert!(Instant::now() < deadline, "no worker read the change");
                std::thread::sleep(Duration::from_millis(20));
                refresh();
            }
            assert!(answers() > answers_before, "a change counts as an answer");
            let after = files_fingerprint(&home);
            assert_ne!(after, before);
            assert_eq!(
                after,
                files_fingerprint_with(&home, &java::mods_list(&home))
            );
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_retired_hnmod_is_listed_to_remove_but_never_built() {
        use std::io::Write;
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(native_mods::INSTALLED);
        fs::create_dir_all(&folder).unwrap();
        let before = fingerprint(home.path(), None);
        // As launchers before 0.2.70 installed them (#17934): `horizon-native.json` and
        // `mixins/<id>/`, which today's package reader refuses.
        for name in ["teem_client-0.1.0.hnmod", "zoom.hnmod"] {
            let mut zip = zip::ZipWriter::new(fs::File::create(folder.join(name)).unwrap());
            zip.start_file(
                "horizon-native.json",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(b"{\"schema\": 1}").unwrap();
            zip.finish().unwrap();
        }
        let record = crate::github_mods::Origin {
            id: "zoom".into(),
            version: "1.0".into(),
            owner: "example".into(),
            repo: "zoom".into(),
            tag: None,
            commit: "a".repeat(40),
            asset: None,
            sha256: "ab".repeat(32),
        };
        fs::write(
            folder.join("zoom.origin.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        assert_ne!(
            before,
            fingerprint(home.path(), None),
            "the Mods page reads the folder again"
        );
        let files = untracked(home.path());
        let seen: Vec<_> = files.iter().map(|m| m.file.as_str()).collect();
        assert_eq!(
            seen,
            [
                "horizon-native-mods/teem_client-0.1.0.hnmod",
                "horizon-native-mods/zoom.hnmod"
            ]
        );
        assert!(
            files.iter().all(|m| m.icon.is_err()),
            "each row says why it doesn't load"
        );
        assert!(
            files[1].origin.is_none(),
            "Remove deletes the file itself, not a GitHub install's .hmod"
        );
        for file in &files {
            java::set_enabled(home.path(), &file.id, true).unwrap();
        }
        assert!(enabled(home.path()).is_empty(), "nothing to build");
        assert!(bundles_on(home.path()).is_empty());
    }

    #[test]
    fn an_old_format_hmod_says_it_needs_a_new_sdk_version_and_asks_for_no_build() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(native_mods::INSTALLED);
        fs::create_dir_all(&folder).unwrap();
        let mut zip =
            zip::ZipWriter::new(fs::File::create(folder.join("fullbright.hmod")).unwrap());
        zip.start_file(
            "horizon-native.json",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        std::io::Write::write_all(&mut zip, b"{\"schema\": 1}").unwrap();
        zip.finish().unwrap();
        let files = untracked(home.path());
        assert!(files[0].legacy && !files[0].retired());
        assert_eq!(files[0].note(), Some(legacy_note()));
        assert!(!asks_for_build(&files));
        assert!(enabled(home.path()).is_empty());
    }

    /// `<file>.hmod` in `home`'s native folder: a package whose id is the TOML value `id`, with
    /// `[[inject]]` when `inject`.
    fn write_hmod(home: &Path, file: &str, id: &str, inject: bool) {
        let rows = if inject {
            "[[inject]]\nid = 'tick'\nat = 'game::tick'\nkind = 'head'\nwith = 'tick'\n"
        } else {
            ""
        };
        write_hmod_rows(home, file, id, rows);
    }

    /// [`write_hmod`] with `rows` after the `[native]` table.
    fn write_hmod_rows(home: &Path, file: &str, id: &str, rows: &str) {
        use std::io::Write;
        let folder = home.join(native_mods::INSTALLED);
        fs::create_dir_all(&folder).unwrap();
        let pin = "a".repeat(40);
        let manifest = format!(
            "id = {id}\nname = 'Tick'\nversion = '1.0'\napi = '0.2'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n{rows}"
        );
        let mut zip =
            zip::ZipWriter::new(fs::File::create(folder.join(format!("{file}.hmod"))).unwrap());
        for (name, bytes) in [
            ("horizon-mod.toml", manifest.as_str()),
            (
                "Cargo.toml",
                "[package]\nname = 'tick'\nversion = '1.0.0'\n",
            ),
            ("src/lib.rs", "pub fn hooks() {}\n"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    /// A mod an older build compiled with an OVERWRITE mixin that pins no fingerprint (before
    /// #20554) still matches that build, so Play starts the build instead of making a new one
    /// that would refuse the mod (#21360).
    #[test]
    fn an_older_builds_unpinned_overwrite_mod_matches_its_build() {
        let home = tempfile::tempdir().unwrap();
        write_hmod_rows(
            home.path(),
            "aerobatica",
            "'aerobatica'",
            "[[native.mixin]]\nid = 'turn-handler'\ntarget = 'game::Game::tick'\nkind = 'OVERWRITE'\nhelper = 'src/lib.rs'\n",
        );
        java::set_enabled(home.path(), "aerobatica", true).unwrap();
        let on = enabled(home.path());
        let digest = on.first().and_then(|m| m.2.clone());
        assert!(digest.is_some(), "{on:?}");
        let built = [("aerobatica".to_owned(), "1.0".to_owned(), digest)];
        assert_eq!(state(&on, Some(built.as_slice())), State::UpToDate);
        let undigested = [("aerobatica".to_owned(), "1.0".to_owned(), None)];
        assert_eq!(state(&on, Some(undigested.as_slice())), State::UpToDate);

        // Other files at the same version are another mod than the one built.
        write_hmod_rows(
            home.path(),
            "aerobatica",
            "'aerobatica'",
            "[[native.mixin]]\nid = 'turn-handler-2'\ntarget = 'game::Game::tick'\nkind = 'OVERWRITE'\nhelper = 'src/lib.rs'\n",
        );
        assert_eq!(
            state(&enabled(home.path()), Some(built.as_slice())),
            State::Outdated
        );
    }

    #[test]
    fn a_mod_with_the_removed_inject_keeps_its_id_and_switch() {
        let home = tempfile::tempdir().unwrap();
        write_hmod(home.path(), "listener", "'tick_listener'", true);
        let files = untracked(home.path());
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].id, "tick_listener",
            "the manifest's id, not the file name"
        );
        assert!(files[0].switch, "the Mods page can turn it off");
        assert_eq!(files[0].note(), None);
    }

    #[test]
    fn a_retired_inject_file_beside_its_replacement_switches_only_the_replacement() {
        let home = tempfile::tempdir().unwrap();
        write_hmod(home.path(), "old_listener", "'tick_listener'", true);
        write_hmod(home.path(), "tick_listener", "'tick_listener'", false);
        let rows: Vec<_> = untracked(home.path())
            .iter()
            .map(|f| (f.file.clone(), f.id.clone(), f.switch, f.note().is_some()))
            .collect();
        let folder = native_mods::INSTALLED;
        assert_eq!(
            rows,
            [
                (
                    format!("{folder}/old_listener.hmod"),
                    "tick_listener".into(),
                    false,
                    true
                ),
                (
                    format!("{folder}/tick_listener.hmod"),
                    "tick_listener".into(),
                    true,
                    false
                ),
            ]
        );
    }

    #[test]
    fn removing_a_github_retired_inject_file_leaves_its_replacement_on() {
        let home = tempfile::tempdir().unwrap();
        write_hmod(home.path(), "tick_listener", "'tick_listener'", true);
        write_hmod(home.path(), "tick_v2", "'tick_listener'", false);
        let origin = crate::github_mods::Origin {
            id: "tick_listener".into(),
            version: "1.0".into(),
            owner: "acme".into(),
            repo: "tick".into(),
            tag: None,
            commit: "a".repeat(40),
            asset: None,
            sha256: String::new(),
        };
        let folder = home.path().join(native_mods::INSTALLED);
        fs::write(
            folder.join("tick_listener.origin.json"),
            serde_json::to_string(&origin).unwrap(),
        )
        .unwrap();
        java::set_enabled(home.path(), "tick_listener", true).unwrap();
        let files = untracked(home.path());
        let old = files
            .iter()
            .find(|f| f.file.ends_with("/tick_listener.hmod"))
            .unwrap();
        assert!(old.origin.is_some() && old.shares_id());
        crate::github_mods::remove_installed(home.path(), old).unwrap();
        assert!(!folder.join("tick_listener.hmod").exists());
        assert!(folder.join("tick_v2.hmod").exists());
        assert!(
            java::is_enabled(home.path(), "tick_listener"),
            "the replacement stays on"
        );
    }

    #[test]
    fn a_retired_inject_file_with_an_id_no_manifest_could_have_gets_no_switch() {
        let home = tempfile::tempdir().unwrap();
        for (file, id) in [("broken", "\"tick\\nmod.other:true\""), ("upper", "'Tick'")] {
            write_hmod(home.path(), file, id, true);
        }
        for file in untracked(home.path()) {
            assert!(!file.switch, "{}", file.file);
            assert!(!file.id.contains('\n'), "{:?}", file.id);
        }
    }

    #[test]
    fn a_retired_hnmod_offers_only_remove_and_asks_for_no_build() {
        use std::io::Write;
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(native_mods::INSTALLED);
        fs::create_dir_all(&folder).unwrap();
        let mut zip = zip::ZipWriter::new(fs::File::create(folder.join("zoom.hnmod")).unwrap());
        zip.start_file(
            "horizon-native.json",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"{\"schema\": 1}").unwrap();
        zip.finish().unwrap();
        let files = untracked(home.path());
        assert!(files[0].retired());
        assert_eq!(
            files[0].note(),
            Some("Old format (.hnmod): ask its author to republish it as .hmod"),
            "the row says why, not the package reader's refusal"
        );
        assert!(!asks_for_build(&files), "no build card for it alone");

        // A supported mod with the id the retired file's name gives: only it has a switch, so
        // switching the retired row can't turn `zoom` on or off.
        let pin = "a".repeat(40);
        let mut zip = zip::ZipWriter::new(fs::File::create(folder.join("zoom.hmod")).unwrap());
        let manifest = format!(
            "id = 'zoom'\nname = 'zoom'\nversion = '1.0'\napi = '0.2'\ncapabilities = ['registries']\n[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n"
        );
        for (name, bytes) in [
            ("horizon-mod.toml", manifest.as_str()),
            (
                "Cargo.toml",
                "[package]\nname = 'zoom'\nversion = '1.0.0'\n",
            ),
            ("src/lib.rs", "pub fn hooks() {}\n"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        let files = untracked(home.path());
        let rows: Vec<_> = files
            .iter()
            .map(|f| {
                (
                    f.file.as_str(),
                    f.id.as_str(),
                    f.retired(),
                    f.note().is_some(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("horizon-native-mods/zoom.hmod", "zoom", false, false),
                ("horizon-native-mods/zoom.hnmod", "zoom", true, true)
            ]
        );
        assert!(asks_for_build(&files));

        // A readable backup of the live mod saved as `.hnmod` still never switches `zoom`.
        fs::copy(folder.join("zoom.hmod"), folder.join("zoom.hnmod")).unwrap();
        let switches: Vec<_> = untracked(home.path())
            .iter()
            .map(|f| (f.file.clone(), f.switch))
            .collect();
        assert_eq!(
            switches,
            [
                ("horizon-native-mods/zoom.hmod".to_owned(), true),
                ("horizon-native-mods/zoom.hnmod".to_owned(), false)
            ]
        );
    }

    #[test]
    fn a_native_build_with_no_mods_on_plays_its_base() {
        let installed = ["v1".to_string(), "native-abc1234".to_string()];
        // The mod deleted or turned off since the build: its base plays, so the deleted
        // mod is not compiled into the game that starts.
        assert_eq!(
            unmodded_base("native-abc1234", Some("v1"), &installed),
            "v1"
        );
        // The base is not installed: nothing better to play than the build itself.
        assert_eq!(
            unmodded_base("native-abc1234", Some("v1"), &installed[1..]),
            "native-abc1234"
        );
        // No native build, or a record naming itself: the version stands.
        assert_eq!(unmodded_base("v1", None, &installed), "v1");
        assert_eq!(unmodded_base("v1", Some("v1"), &installed), "v1");
    }

    #[test]
    fn a_build_made_in_another_mode_needs_a_build() {
        use native_mods::Profile::Optimized;
        assert_eq!(in_mode(State::UpToDate, None, Optimized), State::Outdated);
        assert_eq!(
            in_mode(State::UpToDate, Some(Optimized), Optimized),
            State::UpToDate
        );
        assert_eq!(in_mode(State::NoMods, None, Optimized), State::NoMods);
    }

    #[test]
    fn a_build_is_needed_until_the_version_holds_the_mods_turned_on() {
        let on = [m("veinminer", "1.0"), m("zoom", "2.1")];
        assert_eq!(state(&[], None), State::NoMods);
        assert_eq!(
            state(&[], Some(&on)),
            State::NoMods,
            "nothing on: nothing to build"
        );
        assert_eq!(state(&on, None), State::NotBuilt, "not a native build");
        let reordered = [m("zoom", "2.1"), m("veinminer", "1.0")];
        assert_eq!(state(&on, Some(&reordered)), State::UpToDate);
        assert_eq!(
            state(&on, Some(&[m("veinminer", "1.0")])),
            State::Outdated,
            "a mod turned on since"
        );
        assert_eq!(
            state(&on[..1], Some(&on)),
            State::Outdated,
            "a mod turned off since"
        );
        assert_eq!(
            state(&on, Some(&[m("veinminer", "1.1"), m("zoom", "2.1")])),
            State::Outdated,
            "a mod updated since"
        );
    }

    #[test]
    fn the_same_version_with_other_files_needs_a_build() {
        let on = [d("zoom", "2.1", "aa")];
        assert_eq!(state(&on, Some(&[d("zoom", "2.1", "aa")])), State::UpToDate);
        assert_eq!(
            state(&on, Some(&[d("zoom", "2.1", "bb")])),
            State::Outdated,
            "reinstalled without a version bump"
        );
        assert_eq!(
            state(&on, Some(&[m("zoom", "2.1")])),
            State::UpToDate,
            "a build from before the digest was kept"
        );
    }

    #[test]
    fn native_mods_json_gives_the_built_mods() {
        let about = serde_json::json!({
            "base": "v0.1.0", "horizon": "abc", "rust": "1.99.1",
            "mods": [{"id": "zoom", "version": "2.1"}, {"id": "x"}, {"id": "y", "version": "1", "sha256": "ab"}],
        });
        assert_eq!(parse_built(&about), [m("zoom", "2.1"), d("y", "1", "ab")]);
        assert!(parse_built(&serde_json::json!({})).is_empty());
        let about = serde_json::json!({
            "mods": [{"id": "zoom", "version": "2.1"}],
            "left_out": [{"id": "hitbox_plus", "version": "1.3.0", "sha256": "aa", "why": "other-version"}],
        });
        let build = parse_built(&about);
        let on = [m("zoom", "2.1"), d("hitbox_plus", "1.3.0", "aa")];
        assert_eq!(state(&on, Some(build.as_slice())), State::UpToDate);
        let on = [m("zoom", "2.1"), m("hitbox_plus", "1.3.1")];
        assert_eq!(state(&on, Some(build.as_slice())), State::Outdated);
        let on = [m("zoom", "2.1"), d("hitbox_plus", "1.3.0", "bb")];
        assert_eq!(state(&on, Some(build.as_slice())), State::Outdated);
        assert_eq!(built("v0.1.0"), None, "not a native build");
    }

    #[test]
    fn builds_name_the_horizon_they_were_built_on() {
        assert_eq!(horizon_label("v0.2.93"), "v0.2.93");
        assert_eq!(
            horizon_label("nightly-2026-10-29-4baa571"),
            "Nightly 2026-10-29"
        );
        assert_eq!(horizon_label("nightly-2026-10-29"), "Nightly 2026-10-29");
        let build = Build {
            base: "nightly-2026-10-28-0c02067".into(),
            ..Build::default()
        };
        assert_eq!(build.horizon(), "Nightly 2026-10-28");
        assert_eq!(build.horizon_short(), "Nightly 10-28");
        let release = Build {
            base: "v0.2.93".into(),
            ..Build::default()
        };
        assert_eq!(release.horizon_short(), "v0.2.93");
        assert_eq!(Build::read("v0.1.0"), None, "not a native build");
    }

    /// A build from before pins were recorded that compiled another commit than its Nightly's
    #[test]
    fn only_hmods_in_the_native_folder_are_native() {
        assert!(is_native_file("horizon-native-mods/veinminer.hmod"));
        assert!(!is_native_file("horizon-native-mods-old/x.hmod"));
        assert!(!is_native_file("horizon-mods/zoom.hmod"));
        assert!(!is_native_file("resourcepacks/x.zip"));
    }

    /// Old switches and notices never count as native-code consent.
    #[test]
    fn old_settings_with_the_native_mods_switch_still_read() {
        let s: backend::Settings =
            serde_json::from_str(r#"{"native_mods": true, "native_mods_noticed": true}"#).unwrap();
        assert!(s.native_mods_allowed_at.is_none());
        let s: backend::Settings = serde_json::from_str(r#"{"native_mods": false}"#).unwrap();
        assert!(s.native_mods_allowed_at.is_none());
        let saved = serde_json::to_string(&s).unwrap();
        assert!(!saved.contains("native_mods"), "{saved}");
    }

    #[test]
    fn enabled_names_matches_enabled_ids() {
        let home = tempfile::tempdir().unwrap();
        write_hmod(home.path(), "a_readable", "'tick_mod'", false);
        write_hmod(home.path(), "b_retired", "'retired_mod'", true);
        java::set_enabled(home.path(), "tick_mod", true).unwrap();
        java::set_enabled(home.path(), "retired_mod", true).unwrap();
        let folder = home.path().join(native_mods::INSTALLED);
        fs::write(folder.join("c_garbage.hmod"), b"not a zip").unwrap();

        let enabled_ids: Vec<String> = enabled(home.path())
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        let names = enabled_names(home.path());
        let name_ids: Vec<String> = names.iter().map(|(id, _)| id.clone()).collect();
        assert_eq!(name_ids, enabled_ids);
        assert_eq!(
            names,
            vec![
                ("tick_mod".into(), "Tick".into()),
                ("retired_mod".into(), "retired_mod".into()),
                ("c_garbage".into(), "c_garbage".into()),
            ]
        );
    }
}
