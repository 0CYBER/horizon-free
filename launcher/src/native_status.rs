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
    /// The mods in it made for an earlier Nightly and adjusted to this one (`About::renamed`).
    pub renamed: Vec<String>,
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
            renamed: about.renamed,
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
    // Never authorize code from the redraw cache: a file can change
    // without a corresponding change in its size or timestamp.
    read_enabled(home, &java::mods_list(home))
        .0
        .into_iter()
        .map(|((id, _, digest), _)| (id, digest))
        .collect()
}

/// Mark the previous permission format as migrated, without granting
/// anything based on which packs or files happen to be installed.
pub fn migrate_native_consents(settings: &mut backend::Settings) -> bool {
    !std::mem::replace(&mut settings.native_consents_migrated, true)
}

/// Persist the migration marker for older launchers sharing this home.
pub fn migrate_native_consents_on_disk() -> Result<(), String> {
    if !backend::Settings::load().native_consents_migrated {
        backend::Settings::edit(|settings| Ok(migrate_native_consents(settings)))?;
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
    unconsented_build(settings, home, home)
}

/// A staged update and its final build share the same destination instance.
pub fn unconsented_build(settings: &backend::Settings, source: &Path, home: &Path) -> Vec<String> {
    let mods = enabled_consents(source);
    let granted = settings.native_mods_allowed_at.is_some()
        && native_mods::installed_build_grant(home, &mods)
            .is_some_and(|(key, digest)| settings.native_mod_consented(&key, &digest));
    if granted {
        Vec::new()
    } else {
        mods.into_iter().map(|(id, _)| id).collect()
    }
}

/// The native mods turned on in game folder `home`, read from their `.hmod`s as a build that
/// holds them reads them ([`Rules::Built`](horizon_platform::mod_package::manifest::Rules::Built)):
/// a mod an older build compiled still matches that build; a new build checks it under every
/// rule. One that can't be read has no version and needs a
/// build (which says why), unless it is switched off ([`broken_on`]). One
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
            Err(_) => {
                if let Some(id) = broken_on(&path, list) {
                    out.push(((id.clone(), String::new(), None), id));
                }
            }
        }
    }
    (out, opened)
}

/// What an `.hmod` that can't be read counts as: its manifest's id while that is on, nothing while
/// it is off (a mod switched off never holds up a build), and its file name when it gives no id.
fn broken_on(path: &Path, list: &str) -> Option<String> {
    match declared_id(path) {
        Some(id) => java::is_enabled_in(list, &id).then_some(id),
        None => Some(stem(path)),
    }
}

/// The mod id an `.hmod`'s manifest declares, even when the file can't otherwise be read.
pub(crate) fn declared_id(path: &Path) -> Option<String> {
    horizon_platform::mod_package::index::native::declared_id(path)
}

/// The files behind [`unreadable_enabled`], each with the name it gives there. Reads every bundle.
pub fn unreadable_files(home: &Path) -> Vec<(String, std::path::PathBuf)> {
    use horizon_platform::mod_package::{index::native::Bundle, manifest::Rules};
    let list = java::mods_list(home);
    hmods(home)
        .into_iter()
        .filter(|path| Bundle::read_with(path, Rules::Built).is_err() && !legacy_format(path))
        .filter_map(|path| Some((broken_on(&path, &list)?, path)))
        .collect()
}

/// [`enabled`], read from the files again whatever is known of them.
pub(crate) fn enabled_now(home: &Path) -> Vec<Mod> {
    let (entries, _) = read_enabled(home, &java::mods_list(home));
    entries.into_iter().map(|(entry, _)| entry).collect()
}

/// [`enabled`]'s mods without their names: see [`enabled_entries`].
pub fn enabled(home: &Path) -> Vec<Mod> {
    enabled_entries(home)
        .into_iter()
        .map(|(entry, _)| entry)
        .collect()
}

/// Check the exact input again before switching to a trial or starting it
/// automatically. An archive can be replaced without changing its id or version.
pub fn trial_current(home: &Path, version: &str) -> bool {
    record(version).is_some_and(|build| trial_inputs_current(home, &build))
}

fn trial_inputs_current(home: &Path, build: &serde_json::Value) -> bool {
    // An exact-pin rollback also needs the check when a build import
    // dialog deferred play. Its recovery inputs are recorded on the build.
    if build["trial_build"] != true && build["startup_retry"] != true {
        return true;
    }
    let mut expected = parse_built(build);
    let count = |key: &str| build[key].as_array().map(Vec::len);
    if count("mods").zip(count("left_out")).map(|(a, b)| a + b) != Some(expected.len())
        || expected.iter().any(|(_, _, digest)| digest.is_none())
    {
        return false;
    }
    let mut enabled = enabled_now(home);
    expected.sort_unstable();
    enabled.sort_unstable();
    expected == enabled && expected.windows(2).all(|pair| pair[0].0 != pair[1].0)
}

/// A build loads every compiled library. One remaining mod cannot authorize the others.
pub(crate) fn build_still_enabled(home: &Path, version: &str) -> bool {
    record(version).is_some_and(|build| all_compiled_mods_enabled(home, &build))
}

fn all_compiled_mods_enabled(home: &Path, build: &serde_json::Value) -> bool {
    use horizon_platform::mod_package::manifest::{Manifest, Rules, MANIFEST};

    let Some(mods) = build["mods"].as_array() else {
        return false;
    };
    if mods.is_empty() {
        return true;
    }
    if build["external_source"].as_bool() == Some(true) {
        // An explicitly built folder is selected as a unit and has no instance mod toggles.
        return native_mods::require_consent().is_ok()
            && mods
                .iter()
                .all(|entry| entry["id"].as_str().is_some_and(|id| !id.is_empty()));
    }
    let list = java::mods_list(home);
    let legacy = build.get("external_source").is_none();
    let (bundles, _) = read_enabled(home, &list);
    let installed_ids = std::cell::OnceCell::new();
    let projects = std::cell::OnceCell::new();
    mods.iter().all(|entry| {
        let Some(id) = entry["id"].as_str().filter(|id| !id.is_empty()) else {
            return false;
        };
        let enabled = java::is_enabled_in(&list, id);
        if !enabled && !legacy {
            return false;
        }
        if bundles
            .iter()
            .any(|((name, _, digest), _)| name == id && digest.is_some())
        {
            return true;
        }
        let local = projects
            .get_or_init(|| {
                fs::read_dir(home.join(native_mods::INSTALLED))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|entry| {
                        let path = entry.path();
                        if !path.join("Cargo.toml").is_file() {
                            return None;
                        }
                        let manifest =
                            Manifest::read_file_with(&path.join(MANIFEST), Rules::Built).ok()?;
                        manifest.native.map(|_| manifest.id)
                    })
                    .collect::<std::collections::HashSet<_>>()
            })
            .contains(id);
        if local {
            return enabled;
        }
        // Older records don't say whether the source was outside the instance.
        // A switch or an installed bundle still identifies an instance project.
        if !legacy || list.lines().filter_map(|line| line.split_once(':'))
            .any(|(key, _)| key.trim().strip_prefix("mod.") == Some(id))
        {
            return false;
        }
        let installed = installed_ids.get_or_init(|| {
            hmods(home)
                .iter()
                .filter_map(|path| declared_id(path))
                .collect::<std::collections::HashSet<_>>()
        });
        if installed.contains(id) {
            return false;
        }
        static NOTICE: std::sync::Once = std::sync::Once::new();
        NOTICE.call_once(|| crate::launcher_log::info(
            "Native build source unknown. Rebuild to let the launcher check which projects are enabled.",
        ));
        true
    })
}

/// The native mods turned on in game folder `home` as `(id, display_name)` pairs.
/// Uses each readable manifest's `name` when non-empty, falling back to its `id`.
pub fn enabled_names(home: &Path) -> Vec<(String, String)> {
    // Names on the permission sheet must be as fresh as its package digests.
    read_enabled(home, &java::mods_list(home))
        .0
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
pub(crate) fn record(version: &str) -> Option<serde_json::Value> {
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

/// Whether native build `version` was made by the rules this launcher builds by
/// (`native-mods.json`'s `rules`).
pub fn built_by_these_rules(version: &str) -> bool {
    record(version).is_some_and(|record| by_these_rules(&record))
}

fn by_these_rules(record: &serde_json::Value) -> bool {
    record["rules"].as_u64() == Some(native_mods::RULES.into())
}

/// `state`, once the rules count: a build that another launcher made by other rules is made again,
/// so a mod that those left out comes back by itself.
pub fn in_rules(state: State, same: bool) -> State {
    if state == State::UpToDate && !same {
        State::Outdated
    } else {
        state
    }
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
pub(crate) fn parse_built(about: &serde_json::Value) -> Vec<Mod> {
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

/// The picker also considers unpacked mods. Subscribe to the same worker as
/// the archive cache; never walk project trees on a frame, even the first one.
pub fn picker_fingerprint(home: &Path, version: Option<&str>) -> (String, u64) {
    let files = fingerprint(home, version);
    let projects = if draws() {
        let mut reads = files_read();
        let read = reads.iter_mut().find(|r| r.home == home).unwrap();
        read.asked = true;
        read.ask_projects = true;
        read.projects
    } else {
        project_fingerprint(home)
    };
    (files, projects)
}

/// A redraw hint, never a proof of fit. Include the project's root (manifest,
/// uses table, wasm, layouts, Cargo files, icon) and the three package trees,
/// not a developer's target directory or symlinked trees. The transaction
/// compares the actual bytes again, regardless of modification times.
fn project_fingerprint(home: &Path) -> u64 {
    use horizon_platform::mod_package::{mod_list, Package};
    use std::hash::{DefaultHasher, Hash, Hasher};

    let mut stamp = 0u64;
    let mut todo = Vec::new();
    for folder in [mod_list::DIR, native_mods::INSTALLED] {
        let Ok(entries) = fs::read_dir(home.join(folder)) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                let path = entry.path();
                if Package::has_manifest(&path) {
                    todo.push((path, true));
                }
            }
        }
    }
    while let Some((dir, root)) = todo.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let path = entry.path();
            if meta.is_dir()
                && root
                && !matches!(entry.file_name().to_str(), Some("src" | "assets" | "data"))
            {
                continue;
            }
            let mut file = DefaultHasher::new();
            path.hash(&mut file);
            meta.len().hash(&mut file);
            meta.modified().ok().hash(&mut file);
            // Enumeration order is unspecified.
            stamp ^= file.finish();
            if meta.is_dir() {
                todo.push((path, false));
            }
        }
    }
    stamp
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
    /// A frame of the picker requested the project trees on the next read.
    ask_projects: bool,
    projects: u64,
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
        ask_projects: false,
        projects: 0,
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
    let projects = std::mem::take(&mut read.ask_projects);
    std::thread::spawn(move || {
        let at = Instant::now();
        let files = files_fingerprint_with(&home, &java::mods_list(&home));
        let projects = projects.then(|| project_fingerprint(&home));
        let mut reads = files_read();
        let Some(read) = reads.iter_mut().find(|read| read.home == home) else {
            return;
        };
        let projects = projects.unwrap_or(read.projects);
        if read.files != files || read.projects != projects {
            read.files = files;
            read.projects = projects;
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

pub(crate) fn hmods(home: &Path) -> Vec<std::path::PathBuf> {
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
pub(crate) mod tests;
