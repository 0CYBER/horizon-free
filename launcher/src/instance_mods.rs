//! Home's Mods tab (docs/design-system.md, "Night"; plan R0, screens 5 and 6): every mod of the
//! selected instance, the browser's and those put in its folder by hand, with its version, where
//! it comes from, an update when the browser found one, and a switch. A Java instance turns a mod
//! off by renaming its jar (`.disabled`, as `java_instance` does); a Horizon instance's mods are
//! the registry's, switched as the game's Options > Mods does. Adding mods is the Mods page's.
//!
//! Each row shows the mod's own icon: Modrinth's for what the browser installed from it (the URLs
//! asked for in one request and kept beside the image cache, the images through the Mods page's
//! cache at the row's size), else the package's icon or the one its jar names, else a generic glyph.
use super::*;
use crate::a11y::A11yName;
use crate::plate::alpha;
use crate::shell::{c, Action};
use build_mode::ModKind;
use horizon_launcher::browser::{
    horizon, images, installed, java, java_instance::switch_jar, modrinth, Kind as PackKind,
    SourceId,
};
use servers_page::Field;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use theme::night;

/// A turned-off jar's suffix, which the loaders don't read.
const OFF: &str = ".disabled";

/// A mod as the tab lists it.
#[derive(Clone)]
pub(super) struct ModRow {
    /// Its file in the instance, as it is when on (`mods/lumen-0.6.2.jar`).
    pub(super) file: String,
    pub(super) name: String,
    pub(super) version: String,
    pub(super) on: bool,
    /// What the browser knows of it; None: a file put in by hand.
    pub(super) entry: Option<installed::Entry>,
    /// Its validated package icon or jar icon, kept between draws.
    pub(super) icon: Option<Arc<gpui::Image>>,
    pub(super) error: Option<String>,
    /// The browser lists it, but its file is not found (a registry mod from before the cutover):
    /// the row says so and offers Remove, instead of an error.
    pub(super) missing: bool,
    pub(super) native: Option<native_status::Installed>,
    pub(super) internals: Vec<String>,
    /// What the package is and its mod id, for a Horizon mod; None for a Java jar.
    pub(super) kind: Option<(ModKind, String)>,
    /// Titles of other installed mods in this instance that require this mod.
    pub(super) required_by: Vec<String>,
    /// Required dependencies of this mod that are missing or disabled.
    pub(super) missing_deps: Vec<String>,
    /// A Horizon mod's file as it was when the list was read: its size and time.
    pub(super) stamp: Option<(u64, SystemTime)>,
}

/// The size and time of the file at `path`, which tell a replaced file from the one before.
fn stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

impl ModRow {
    /// Whether it is a native mod in the format from before the SDK, which asks for no build:
    /// its note says so ([`native_status::legacy_note`], set as the list is read).
    pub(super) fn legacy(&self) -> bool {
        self.error.as_deref() == Some(native_status::legacy_note())
    }

    /// Its mod id when it is a native mod: one that builds, needs the native permission and has
    /// a build log. A hand-copied `.hmod` in `horizon-mods/` is not one.
    pub(super) fn native_id(&self) -> Option<&str> {
        match (&self.kind, &self.native) {
            (Some((ModKind::Native, id)), _) => Some(id.as_str()),
            (_, Some(n)) if n.native() => Some(n.id.as_str()),
            _ => None,
        }
    }

    /// Whether it has an on/off switch: a local file has none when switching it could switch
    /// another mod (`native_status::Installed::switch`).
    pub(super) fn has_switch(&self) -> bool {
        self.native.as_ref().is_none_or(|n| n.switch)
    }

    /// Whether the row says how its mod fits the game.
    /// Not while it is off: the route kept for it is for when it returns.
    pub(super) fn shows_route(&self) -> bool {
        self.on && self.has_switch()
    }

    /// The native mod the Blocks row's route chip is about, if it has one.
    fn route_chip_id(&self) -> Option<&str> {
        self.kind
            .as_ref()
            .filter(|(kind, _)| *kind == ModKind::Native)
            // Its menu can turn the mod off: not from a row that may not switch that id.
            .filter(|_| self.shows_route())
            .map(|(_, id)| id.as_str())
    }

    /// Its file on disk: a turned-off Java jar is stored with `.disabled`.
    pub(super) fn actual_file(&self) -> String {
        if !self.on && self.file.ends_with(".jar") {
            format!("{}{OFF}", self.file)
        } else {
            self.file.clone()
        }
    }
}

/// How long a failed icon request waits before its ids may be asked again, so a
/// failure plus the render it triggers cannot re-ask on every draw.
const ICON_RETRY_DELAY: Duration = Duration::from_secs(60);

/// Modrinth projects' icon URLs by project id, kept on disk beside the image cache so the icons
/// show offline too; each id is asked for once a session unless its request failed, in which
/// case it becomes due again after [`ICON_RETRY_DELAY`].
#[derive(Default)]
pub(super) struct ProjectIcons {
    urls: HashMap<String, String>,
    loaded: bool,
    asked: HashSet<String>,
    retry_after: HashMap<String, Instant>,
}

impl ProjectIcons {
    pub(super) fn url(&self, project: &str) -> Option<&str> {
        self.urls.get(project).map(String::as_str)
    }

    /// The ids worth asking for now: not cached, not already asked (or in
    /// flight), and past any failed ask's retry deadline.
    fn todo(&mut self, ids: Vec<String>, now: Instant) -> Vec<String> {
        self.retry_after.retain(|_, deadline| *deadline > now);
        ids.into_iter()
            .filter(|id| {
                !self.urls.contains_key(id)
                    && !self.retry_after.contains_key(id)
                    && self.asked.insert(id.clone())
            })
            .collect()
    }

    /// Unfinished ids past the completed chunks are asked again later, but
    /// only once the retry delay passes; ids in a completed chunk stay asked
    /// even when the project has no icon.
    fn failed(&mut self, retry: &[String], completed: usize, now: Instant) {
        let deadline = now + ICON_RETRY_DELAY;
        for id in &retry[completed.min(retry.len())..] {
            self.asked.remove(id);
            self.retry_after.insert(id.clone(), deadline);
        }
    }
}

fn project_icons_file() -> PathBuf {
    backend::data_dir().join("mod-browser/project-icons.json")
}

#[derive(Default)]
pub(super) struct InstanceMods {
    home: Option<PathBuf>,
    pub(super) fresh: bool,
    /// The last read's error, shown instead of an empty list. While it
    /// stands the read is not retried on every draw; a fingerprint change
    /// or an explicit invalidation clears it and reads again.
    failed: Option<String>,
    reading: bool,
    // Dropping the reader on an instance switch cancels delivery from the old scan.
    reader: Option<gpui::Task<()>>,
    pending_names: Vec<String>,
    pub(super) list: Vec<ModRow>,
    /// The browser was installing at the last draw: its end changes the list.
    was_busy: bool,
    /// Only the rows near the view are built (a modpack has hundreds), measured again when the
    /// shown list changes (its length and the filter).
    pub(super) cull: cull::Cull,
    pub(super) shown: (usize, String),
    fingerprint: String,
    /// A read of this home has delivered a list: while the next one runs, that list stays up.
    read_once: bool,
    /// Rows ticked for removal together, by file. Pruned to the list on every read, and
    /// reset with the rest of the state when the instance changes.
    pub(super) selected: HashSet<String>,
    /// Remove selected was clicked once: the next click removes for good.
    pub(super) confirm_remove_selected: bool,
    /// When the fingerprint last changed: a read only starts once it has settled, so a
    /// burst of file writes (a build finishing) does not retrigger a full rescan per draw.
    fingerprint_since: Option<Instant>,
    /// Set by explicit invalidation (a toggle, install end, instance switch) so the next
    /// read bypasses the settle window even when the action itself changes the fingerprint.
    force_read: bool,
    /// One pending redraw scheduled for the end of the settle window; dropped when the
    /// instance switches, the fingerprint moves again, or a read begins.
    settle_wake: Option<gpui::Task<()>>,
    /// The WebAssembly mods the instance's game refuses to load, by file, with why.
    pub(super) refused: HashMap<String, String>,
    /// Those that can't be compared with it: whether they load, only the game can tell.
    pub(super) unchecked: HashSet<String>,
    /// The folder and the version [`refused`](Self::refused) was last asked about.
    refused_for: Option<(String, String)>,
    /// The files asked about then, each as it was: a file that changes loses what was said of it.
    refused_files: HashMap<String, (u64, SystemTime)>,
    refused_check: Option<gpui::Task<()>>,
}

/// How long the native-file fingerprint must stay unchanged before a rescan starts: file
/// writes landing during one would otherwise retrigger a full re-read of every `.hmod`
/// on every draw until they settle (#24532).
const FINGERPRINT_SETTLE: Duration = Duration::from_millis(250);
/// How often mods are compared with a game nothing is known about yet (the release list is still
/// on its way, or the computer is offline), and how long after each try.
const REFUSED_TRIES: usize = 5;
const REFUSED_RETRY: Duration = Duration::from_secs(20);

impl InstanceMods {
    /// Whether the list can be drawn: read and current, or read before and only being read again
    /// (after a switch, say), so the rows stay put instead of blinking to "Reading the mods…".
    pub(super) fn listed(&self) -> bool {
        self.fresh || (self.read_once && self.failed.is_none())
    }

    pub(super) fn pending_list(&self, scroll: &gpui::ScrollHandle) -> Div {
        self.cull.column(
            scroll,
            self.pending_names.len(),
            0.,
            |_| false,
            |i| {
                div()
                    .px(px(18.))
                    .py(px(4.))
                    .child(self.pending_names[i].clone())
            },
        )
    }

    /// The WebAssembly files to ask about, when the files or the game changed since the last ask.
    fn begin_wasm_check(&mut self, version: &str) -> Option<Vec<String>> {
        let about = (self.fingerprint.clone(), version.to_owned());
        if self.refused_for.as_ref() == Some(&about) {
            return None;
        }
        let same_game = matches!(&self.refused_for, Some((_, asked)) if asked == version);
        self.refused_for = Some(about);
        let rows = self
            .list
            .iter()
            .filter(|row| !row.missing && row.native_id().is_none() && row.file.ends_with(".hmod"));
        let files = rows.clone().map(|row| row.file.clone()).collect();
        let now = rows
            .filter_map(|row| Some((row.file.clone(), row.stamp?)))
            .collect::<HashMap<_, _>>();
        let before = std::mem::replace(&mut self.refused_files, now);
        // What was said of a file that is still the same, on the same game, stays up until the
        // new answer: clearing it would draw the file as ready for a moment.
        let now = &self.refused_files;
        let same = |file: &String| {
            same_game
                && now
                    .get(file)
                    .is_some_and(|stamp| before.get(file) == Some(stamp))
        };
        self.refused.retain(|file, _| same(file));
        self.unchecked.retain(&same);
        Some(files)
    }

    fn invalidate(&mut self) {
        self.fresh = false;
        self.failed = None;
        // An explicit invalidation (the player toggled a mod, an install ended) reads at once,
        // even when the action itself rewrites a fingerprinted file before the next draw.
        self.force_read = true;
        self.fingerprint_since = None;
        self.settle_wake = None;
    }

    /// Time left in the settle window before a read may start, or `None` when due now.
    /// Explicit invalidation is due at once; a background fingerprint change waits out
    /// [`FINGERPRINT_SETTLE`] so one burst of writes is one rescan, not many.
    fn settle_remaining(&self, now: Instant) -> Option<Duration> {
        if self.force_read {
            return None;
        }
        let since = self.fingerprint_since?;
        FINGERPRINT_SETTLE
            .checked_sub(now.saturating_duration_since(since))
            .filter(|remaining| !remaining.is_zero())
    }

    /// Invalidates the cached list when the native-file fingerprint changes.
    fn observe_fingerprint(&mut self, fingerprint: String, now: Instant) {
        if self.fingerprint != fingerprint {
            self.fingerprint = fingerprint;
            self.fresh = false;
            self.failed = None;
            self.fingerprint_since = Some(now);
            self.settle_wake = None;
        }
    }

    /// Marks a read pending and returns the fingerprint its result must match.
    fn begin_read(&mut self) -> String {
        self.reading = true;
        self.force_read = false;
        self.fingerprint_since = None;
        self.settle_wake = None;
        self.cull.reset();
        self.pending_names.clear();
        self.fingerprint.clone()
    }

    /// Delivers a read, marking it fresh only if its fingerprint is still current.
    fn complete_read(&mut self, home: &Path, fingerprint: &str, list: Vec<ModRow>) {
        self.reading = false;
        if self.home.as_deref() == Some(home) {
            self.pending_names.clear();
            self.cull.reset();
            let (selected, changed) = selection_after_read(&self.selected, &self.list, &list);
            if changed || selected.is_empty() {
                self.confirm_remove_selected = false;
            }
            self.selected = selected;
            self.list = list;
            self.failed = None;
            self.read_once = true;
            self.fresh = self.fingerprint == fingerprint;
        }
    }

    /// Delivers a failed read: keeps it retryable (never fresh), remembers
    /// the error so draws don't retry in a loop, and returns it for the
    /// notice. A read a newer fingerprint has overtaken is just dropped.
    fn fail_read(&mut self, home: &Path, fingerprint: &str, error: String) -> Option<String> {
        self.reading = false;
        if self.home.as_deref() == Some(home) && self.fingerprint == fingerprint {
            self.pending_names.clear();
            self.fresh = false;
            self.failed = Some(error.clone());
            Some(error)
        } else {
            None
        }
    }
}

/// The ticked files that are still rows of `list`: a mod removed or renamed since it was
/// ticked drops out of the selection instead of being removed by a stale name.
fn prune_selected(selected: &HashSet<String>, list: &[ModRow]) -> HashSet<String> {
    list.iter()
        .map(|r| &r.file)
        .filter(|f| selected.contains(*f))
        .cloned()
        .collect()
}

fn selection_after_read(
    selected: &HashSet<String>,
    old: &[ModRow],
    new: &[ModRow],
) -> (HashSet<String>, bool) {
    let pruned = prune_selected(selected, new);
    let changed = &pruned != selected
        || old
            .iter()
            .filter(|row| selected.contains(&row.file))
            .any(|old_row| {
                new.iter()
                    .find(|new_row| new_row.file == old_row.file)
                    .is_some_and(|new_row| new_row.missing != old_row.missing)
            });
    (pruned, changed)
}

/// Ticks or unticks `file` for removal together.
fn toggle_selected(selected: &mut HashSet<String>, file: &str) {
    if !selected.remove(file) {
        selected.insert(file.to_string());
    }
}

impl InstanceMods {
    /// Ticks or unticks one row; any change disarms Remove selected's confirmation.
    pub(super) fn toggle_select(&mut self, file: &str) {
        toggle_selected(&mut self.selected, file);
        self.confirm_remove_selected = false;
    }

    /// Unticks one row; disarms Remove selected's confirmation only if it was ticked.
    pub(super) fn untick(&mut self, file: &str) {
        if self.selected.remove(file) {
            self.confirm_remove_selected = false;
        }
    }

    /// Ticks every visible row, or unticks them all when they are all ticked already.
    pub(super) fn select_visible(&mut self, visible: &[ModRow]) {
        if visible.iter().all(|r| self.selected.contains(&r.file)) {
            for row in visible {
                self.selected.remove(&row.file);
            }
        } else {
            self.selected.extend(visible.iter().map(|r| r.file.clone()));
        }
        self.confirm_remove_selected = false;
    }
}

/// The mods of the instance at `home`: a Java one's jars in `mods/` (on or off), a Horizon one's
/// registry mods. Each jar names itself (`fabric.mod.json`, `quilt.mod.json`...), else its file.
fn read_reporting(
    home: &Path,
    java_instance: bool,
    mut found: impl FnMut(&str),
) -> Result<Vec<ModRow>, String> {
    let installed = installed::Installed::load(home)?;
    let entries: Vec<installed::Entry> = installed
        .entries
        .into_iter()
        .filter(|e| e.kind == PackKind::Mod)
        .collect();
    let mut rows: Vec<ModRow> = if java_instance {
        let Ok(dir) = std::fs::read_dir(home.join("mods")) else {
            return Ok(Vec::new());
        };
        dir.flatten()
            .filter_map(|f| {
                let name = f.file_name().to_string_lossy().into_owned();
                let on = name.ends_with(".jar");
                let jar = name.strip_suffix(OFF).unwrap_or(&name);
                (jar.ends_with(".jar") && f.path().is_file()).then(|| {
                    let file = format!("mods/{jar}");
                    let entry = entries.iter().find(|e| e.file == file).cloned();
                    let (name, version) = match &entry {
                        Some(e) => (e.title.clone(), e.number.clone()),
                        None => horizon_port_pack::jar::read(&f.path())
                            .map(|j| (j.name, j.version))
                            .unwrap_or_default(),
                    };
                    // A jar that can't be read, or names nothing, goes by its file.
                    let name = match name.trim().is_empty() {
                        true => jar.trim_end_matches(".jar").into(),
                        false => name,
                    };
                    let icon = images::jar_icon(&f.path(), images::ROW)
                        .map(|png| Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png)));
                    ModRow {
                        file,
                        name,
                        version,
                        on,
                        entry,
                        icon,
                        error: None,
                        missing: false,
                        native: None,
                        internals: Vec::new(),
                        kind: None,
                        required_by: Vec::new(),
                        missing_deps: Vec::new(),
                        stamp: None,
                    }
                })
            })
            .inspect(|row| found(&row.name))
            .collect()
    } else {
        entries
            .into_iter()
            .map(|e| {
                let missing = installed::file_missing(home, &e);
                let package =
                    horizon_platform::mod_package::manifest::Package::read(&home.join(&e.file));
                let icon = mod_icons::load(package.as_ref().map(|p| p.icon.as_ref()));
                // An old-format native mod says what it needs, not the package reader's refusal.
                let error = icon.error.map(|error| {
                    match native_status::legacy_format(&home.join(&e.file)) {
                        true => native_status::legacy_note().to_owned(),
                        false => error,
                    }
                });
                ModRow {
                    stamp: stamp(&home.join(&e.file)),
                    file: e.file.clone(),
                    name: e.title.clone(),
                    version: e.number.clone(),
                    on: horizon::mod_id(&e).is_some_and(|id| java::is_enabled(home, id)),
                    entry: Some(e),
                    icon: icon.image,
                    error: error.filter(|_| !missing),
                    missing,
                    native: None,
                    internals: package
                        .as_ref()
                        .map(|p| native_status::declared_internals(&p.manifest))
                        .unwrap_or_default(),
                    kind: package
                        .as_ref()
                        .ok()
                        .map(|p| (ModKind::of(&p.manifest), p.manifest.id.clone())),
                    required_by: Vec::new(),
                    missing_deps: Vec::new(),
                }
            })
            .inspect(|row| found(&row.name))
            .collect()
    };
    if !java_instance {
        let untracked = native_status::untracked_reporting(home, found);
        rows.extend(untracked.into_iter().map(|native| {
            let icon = mod_icons::load(native.icon.as_ref().map(|i| i.as_deref()));
            // A hand-copied `.hmod` in `horizon-mods/` is wasm or content: its manifest says which.
            let kind = if native.native() {
                Some(ModKind::Native)
            } else {
                horizon_platform::mod_package::manifest::Package::read(&home.join(&native.file))
                    .ok()
                    .map(|p| ModKind::of(&p.manifest))
            };
            ModRow {
                stamp: stamp(&home.join(&native.file)),
                file: native.file.clone(),
                name: native.id.clone(),
                version: native.version.clone(),
                on: java::is_enabled(home, &native.id),
                entry: None,
                icon: icon.image,
                error: native.note().map(String::from).or(icon.error),
                missing: false,
                kind: kind.map(|kind| (kind, native.id.clone())),
                internals: native.internals.clone(),
                native: Some(native),
                required_by: Vec::new(),
                missing_deps: Vec::new(),
            }
        }));
    }
    populate_row_dependencies(home, &mut rows);
    rows.sort_by_key(|r| r.name.to_lowercase());
    Ok(rows)
}

fn holders(rows: &[ModRow]) -> impl Iterator<Item = &installed::Entry> {
    rows.iter()
        .filter(|r| r.on)
        .filter_map(|r| r.entry.as_ref())
        .filter(|e| !e.pinned_deps.is_empty())
}

/// What a Java instance's rows depend on: its manifest and its jars. The
/// Horizon fingerprint names the manifest but not a Java instance's jars,
/// whose folder a hand install changes without any launcher action.
fn java_fingerprint(home: &Path) -> String {
    let mut out = format!("{}\n", home.display());
    for path in [home.join("mod-browser.json"), home.join("horizon-mods.txt")] {
        let meta = path.symlink_metadata().ok();
        let time = meta.as_ref().and_then(|m| m.modified().ok());
        out += &format!(
            "\n{} {:?} {time:?}",
            path.display(),
            meta.as_ref().map(|m| m.len())
        );
    }
    if let Ok(entries) = std::fs::read_dir(home.join("mods")) {
        let mut names: Vec<String> = entries
            .flatten()
            .map(|e| {
                let meta = e.metadata().ok();
                let time = meta.as_ref().and_then(|m| m.modified().ok());
                format!(
                    "{} {:?} {time:?}",
                    e.file_name().to_string_lossy(),
                    meta.map(|m| m.len())
                )
            })
            .collect();
        names.sort();
        out += &names.join("\n");
    }
    out
}

/// Computes `required_by` and `missing_deps` for each `ModRow` from tracked entry metadata,
/// local `.hmod` `horizon-mod.toml` `[dependencies]`, and Horizon's in-memory registry index.
fn populate_row_dependencies(home: &Path, rows: &mut [ModRow]) {
    let index = horizon::known_index();
    let mods: Vec<installed::InstalledModDeps> = rows
        .iter()
        .map(|row| {
            let mut ids = Vec::new();
            if let Some(e) = &row.entry {
                ids.push(e.project.clone());
                if !e.slug.is_empty() && !ids.contains(&e.slug) {
                    ids.push(e.slug.clone());
                }
                if let Some(mid) = horizon::mod_id(e) {
                    if !ids.iter().any(|id| id == mid) {
                        ids.push(mid.to_owned());
                    }
                }
            }
            if let Some((_, id)) = &row.kind {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
            if let Some(n) = &row.native {
                if !ids.contains(&n.id) {
                    ids.push(n.id.clone());
                }
            }
            let mut requires = match &row.entry {
                Some(e) => installed::entry_required_deps(home, e),
                None => Vec::new(),
            };
            if row.entry.is_none() {
                if let Ok(pkg) =
                    horizon_platform::mod_package::manifest::Package::read(&home.join(&row.file))
                {
                    for (id, dep) in &pkg.manifest.dependencies {
                        if !dep.details().optional && !requires.contains(id) {
                            requires.push(id.clone());
                        }
                    }
                }
            }
            installed::InstalledModDeps {
                source: row
                    .entry
                    .as_ref()
                    .map_or(horizon_launcher::browser::SourceId::Horizon, |e| e.source),
                ids,
                title: row.name.clone(),
                active: row.on && !row.missing,
                requires,
            }
        })
        .collect();
    let statuses = installed::compute_dependency_status(&mods, &|source, id| {
        (source == horizon_launcher::browser::SourceId::Horizon).then(|| {
            index
                .as_ref()
                .and_then(|idx| idx.project(id).map(|p| p.name.clone()))
        })?
    });
    for (row, status) in rows.iter_mut().zip(statuses) {
        row.required_by = status.required_by;
        row.missing_deps = status.missing_deps;
    }
}

/// What a missing-only removal did, for the notice.
#[derive(Debug, Default, PartialEq)]
struct Forgotten {
    dropped: usize,
    /// Rows whose entry or file changed since the list was read: kept.
    changed: Vec<String>,
    first_error: Option<String>,
}

/// Drops the entries of the missing `rows` whose file is still not found, each rechecked under
/// the lock (`installed::forget_missing`). No file is touched.
fn forget_missing(home: &Path, rows: &[&ModRow]) -> Forgotten {
    let mut done = Forgotten::default();
    for (row, e) in rows
        .iter()
        .filter(|r| r.missing)
        .filter_map(|r| Some((r, r.entry.as_ref()?)))
    {
        match installed::forget_missing(home, e) {
            Ok(true) => done.dropped += 1,
            Ok(false) => done.changed.push(row.name.clone()),
            Err(error) => {
                done.first_error
                    .get_or_insert(format!("{}: {error}", row.name));
            }
        }
    }
    done
}

impl Launcher {
    pub(super) fn instance_mods_changed(&mut self) {
        self.instance_mods.invalidate();
        self.instance_mods.cull.reset();
        self.recheck_held();
    }

    /// Whether the selected instance has mods to show: Horizon's always, a Java one with a loader.
    pub(super) fn has_mods_tab(&self) -> bool {
        self.selected_instance()
            .is_some_and(|i| i.java.as_ref().is_none_or(|j| j.loader.is_some()))
    }

    /// Reads the selected instance's mods off the UI thread, once until something changes them.
    fn load_instance_mods(&mut self, cx: &mut Context<Self>) {
        if self.mod_preview.active {
            return;
        }
        let Some(i) = self.selected_instance() else {
            return;
        };
        let (home, java_instance) = (i.home.clone(), i.java.is_some());
        let m = &mut self.instance_mods;
        if m.home.as_ref() != Some(&home) {
            *m = InstanceMods {
                home: Some(home.clone()),
                force_read: true,
                ..InstanceMods::default()
            };
        }
        let busy = self.mods.busy.is_some();
        if m.was_busy && !busy {
            m.invalidate();
        }
        m.was_busy = busy;
        let fingerprint = if java_instance {
            java_fingerprint(&home)
        } else {
            native_status::fingerprint(&home, None)
        };
        let now = Instant::now();
        m.observe_fingerprint(fingerprint, now);
        if m.fresh || m.reading || m.failed.is_some() {
            if m.fresh && !java_instance {
                self.check_wasm_mods(home, cx);
            }
            return;
        }
        if let Some(remaining) = m.settle_remaining(now) {
            if m.settle_wake.is_none() {
                m.settle_wake = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(remaining).await;
                    let _ = this.update(cx, |this, cx| {
                        this.instance_mods.settle_wake = None;
                        cx.notify();
                    });
                }));
            }
            return;
        }
        let read_fingerprint = m.begin_read();
        let (names, mut pending) = tokio::sync::mpsc::unbounded_channel();
        let task = cx.background_executor().spawn(async move {
            let list = read_reporting(&home, java_instance, |name| {
                let _ = names.send(name.to_owned());
            });
            (home, list)
        });
        let reader = cx.spawn(async move |this, cx| {
            let mut batch = Vec::new();
            while pending.recv_many(&mut batch, 128).await != 0 {
                if this
                    .update(cx, |this, cx| {
                        this.instance_mods.pending_names.append(&mut batch);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let (home, list) = task.await;
            let _ = this.update(cx, |this, cx| {
                match list {
                    Ok(list) => {
                        // A rename outside the launcher leaves mod-browser.json unchanged.
                        let old = &this.instance_mods;
                        if java_instance && old.read_once && holders(&old.list).ne(holders(&list)) {
                            this.mods.request_update_check();
                        }
                        this.instance_mods
                            .complete_read(&home, &read_fingerprint, list);
                        let ids = this
                            .instance_mods
                            .list
                            .iter()
                            .filter_map(|r| r.entry.as_ref())
                            .filter(|e| e.source == SourceId::Modrinth)
                            .map(|e| e.project.clone())
                            .collect();
                        this.ask_project_icons(ids, cx);
                    }
                    Err(error) => {
                        if let Some(error) =
                            this.instance_mods
                                .fail_read(&home, &read_fingerprint, error)
                        {
                            this.mods.message = Some(Err(error));
                        }
                    }
                }
                cx.notify();
            });
        });
        self.instance_mods.reader = Some(reader);
    }

    /// Finds out which of the listed WebAssembly mods the instance's game refuses to load, once
    /// per change of their files or of the game.
    fn check_wasm_mods(&mut self, home: PathBuf, cx: &mut Context<Self>) {
        let Some(version) = self.selected().cloned() else {
            return;
        };
        let Some(files) = self.instance_mods.begin_wasm_check(&version) else {
            return;
        };
        let m = &mut self.instance_mods;
        if files.is_empty() {
            m.refused_check = None;
            return;
        }
        // Dropping an older check cancels its delivery.
        m.refused_check = Some(cx.spawn(async move |this, cx| {
            for _ in 0..REFUSED_TRIES {
                let (version, home, files) = (version.clone(), home.clone(), files.clone());
                let found = cx
                    .background_executor()
                    .spawn(async move { horizon::wasm::refused(&version, &home, &files) })
                    .await;
                let shown = this.update(cx, |this, cx| {
                    this.instance_mods.refused = found.files;
                    this.instance_mods.unchecked = found.unchecked;
                    cx.notify();
                });
                if shown.is_err() || !found.open {
                    return;
                }
                cx.background_executor().timer(REFUSED_RETRY).await;
            }
        }));
    }

    /// Asks Modrinth, in one request, for the icons of `ids` it hasn't been asked for.
    pub(super) fn ask_project_icons(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let icons = &mut self.project_icons;
        if !icons.loaded {
            icons.loaded = true;
            icons.urls = std::fs::read(project_icons_file())
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
        }
        let todo: Vec<String> = icons.todo(ids, Instant::now());
        if todo.is_empty() {
            return;
        }
        let retry = todo.clone();
        let task = cx
            .background_executor()
            .spawn(async move { modrinth::icons(&todo) });
        cx.spawn(async move |this, cx| {
            let (found, completed, error) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.project_icons.urls.extend(found);
                if let Ok(json) = serde_json::to_vec(&this.project_icons.urls) {
                    let file = project_icons_file();
                    let _ = std::fs::create_dir_all(file.parent().unwrap_or(Path::new(".")));
                    let _ = std::fs::write(file, json);
                }
                // A failed chunk's ids are asked again after the retry delay;
                // the chunks that succeeded stay cached instead of being
                // thrown away, and only ids past them become due again.
                if error.is_some() {
                    this.project_icons.failed(&retry, completed, Instant::now());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The image of a Modrinth project's icon at a row's size, once its URL and image are here.
    pub(super) fn project_icon(&mut self, e: &installed::Entry) -> Option<PathBuf> {
        let url = (e.source == SourceId::Modrinth)
            .then(|| self.project_icons.urls.get(&e.project).cloned())
            .flatten()?;
        self.mods_image(&url, images::ROW)
    }

    /// A mod's icon at the row's size: Modrinth's, else its package's or jar's, else a glyph.
    pub(super) fn mod_icon(
        &mut self,
        entry: Option<&installed::Entry>,
        local: Option<Arc<gpui::Image>>,
        side: f32,
        r: f32,
    ) -> Div {
        let n = self.theme.night;
        let remote = entry.and_then(|e| self.project_icon(e));
        let tile = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(side))
            .rounded(px(r))
            .cut_straight();
        match (remote, local) {
            (Some(path), _) => tile.child(gpui::img(path).size(px(side)).rounded(px(r))),
            (None, Some(image)) => tile.child(gpui::img(image).size(px(side)).rounded(px(r))),
            (None, None) => tile
                .bg(alpha(n.card_hi, n.card_hi_alpha))
                .child(blocks::icon("box", side * 0.5, c(n.muted))),
        }
    }

    /// How many mods the selected instance has; None while they are read.
    pub(super) fn instance_mods_count(&mut self, cx: &mut Context<Self>) -> Option<usize> {
        self.mods_load();
        self.load_instance_mods(cx);
        let m = &self.instance_mods;
        m.listed().then_some(m.list.len())
    }

    /// How many of the selected instance's rows have their file missing.
    pub(super) fn missing_mods(&self) -> usize {
        self.instance_mods.list.iter().filter(|r| r.missing).count()
    }

    /// Remove missing, and a missing row's own Remove: the entries of `rows` (all the missing
    /// ones, or the one) whose file is still gone leave the browser's list. No file is touched;
    /// a row that changed since the list was read is kept and named.
    pub(super) fn forget_missing_mods(&mut self, file: Option<&str>) {
        let Some(home) = self.instance_mods.home.clone() else {
            return;
        };
        let Some(_lock) = horizon_launcher::browser::try_lock_home(&home) else {
            self.mods.message = Some(Err(tr("Wait for the current operation to finish.").into()));
            return;
        };
        let rows: Vec<&ModRow> = (self.instance_mods.list.iter())
            .filter(|r| file.is_none_or(|f| r.file == f))
            .collect();
        let done = forget_missing(&home, &rows);
        self.mods.message = Some(if let Some(error) = done.first_error {
            Err(error)
        } else if !done.changed.is_empty() {
            Err(trf(
                "Kept, as its file changed since the list was read: {mods}",
                &[("mods", &done.changed.join(", "))],
            ))
        } else {
            Ok(trf(
                "Missing mods removed: {count}",
                &[("count", &done.dropped.to_string())],
            ))
        });
        self.mods.reload_installed();
        self.mods.reset_lists();
        self.instance_mods_changed();
    }

    /// Shows a switch's result on the row at once, so its toggle and status ease over while the
    /// folder is read again (which confirms it).
    pub(super) fn mark_switched(&mut self, on: bool, is_row: impl Fn(&ModRow) -> bool) {
        if matches!(self.mods.message, Some(Err(_))) || self.pending_consent.is_some() {
            return;
        }
        for row in self.instance_mods.list.iter_mut().filter(|r| is_row(r)) {
            row.on = on;
        }
    }

    /// Says how a switch went, done or failed, over the page: on it, the line would push the
    /// list down.
    pub(super) fn say_switch(&mut self) {
        if let Some(Ok(said) | Err(said)) = self.mods.message.take() {
            crate::glass_toast::say(said);
        }
    }

    pub(super) fn switch_mod(&mut self, row: &ModRow) {
        // A row kept up while the folder is read again may be stale: a registry mod's switch
        // flips what is on disk, which could be the other way from what the row shows. It
        // waits for the read.
        if !self.instance_mods.fresh {
            return;
        }
        self.mods.message = None;
        let home = self.instance_mods.home.clone().unwrap_or_default();
        let java_instance = self.selected_instance().is_some_and(|i| i.java.is_some());
        match &row.entry {
            Some(e) if !java_instance => self.mods_switch(e),
            _ => {
                // switch_jar waits for the home lock, which a background
                // install holds across its download: never block the click
                // handler on it. Try once, like Forget missing does.
                match horizon_launcher::browser::try_lock_home(&home) {
                    Some(_lock) => match &row.entry {
                        Some(e) => self.mods.switch_java(&home, e, !row.on),
                        None => {
                            self.mods.message = switch_jar(&home, &row.file, !row.on).err().map(Err)
                        }
                    },
                    None => {
                        self.mods.message =
                            Some(Err(tr("Wait for the current operation to finish.").into()));
                    }
                }
            }
        }
        // A failed switch leaves the row as it was: read the message before saying it.
        self.mark_switched(!row.on, |r| r.file == row.file);
        self.say_switch();
        self.instance_mods.invalidate();
    }

    /// The Mods tab: its buttons (beside the tabs) and the list.
    pub(super) fn instance_mods_tab(&mut self, cx: &mut Context<Self>) -> (Div, Div) {
        let t = self.theme;
        let n = t.night;
        let busy = self.mods.busy.is_some();
        let updates = self.mods_updatable().len();
        let missing = self.missing_mods();
        let actions = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .children((missing > 0 && !busy).then(|| {
                shell::action("instance-mods-remove-missing", Action::Raised, &t)
                    .a11y_name(trf(
                        "Remove missing ({count})",
                        &[("count", &missing.to_string())],
                    ))
                    .child(shell::label(trf(
                        "Remove missing ({count})",
                        &[("count", &missing.to_string())],
                    )))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.forget_missing_mods(None);
                        cx.notify();
                    }))
            }))
            .children((updates > 0 && !busy).then(|| {
                shell::action("instance-mods-update-all", Action::Raised, &t)
                    .a11y_name(trf(
                        "Update all ({count})",
                        &[("count", &updates.to_string())],
                    ))
                    .child(shell::label(trf(
                        "Update all ({count})",
                        &[("count", &updates.to_string())],
                    )))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.mods_update_all();
                        cx.notify();
                    }))
            }))
            .child(
                shell::action("instance-mods-add", Action::Raised, &t)
                    .a11y_name(tr("Add mods"))
                    .child(shell::label(tr("Add mods").to_string()))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.go(Page::Mods);
                        cx.notify();
                    })),
            );
        let loader = self
            .selected_instance()
            .and_then(|i| i.java.as_ref())
            .map(|j| j.loader.as_ref().map(|l| l.kind.name()));
        let title = match loader {
            Some(Some(loader)) => trf("{loader} mods", &[("loader", loader)]),
            _ => tr("Horizon mods").to_string(),
        };
        let filter = self
            .servers
            .value(Field::InstanceModsFilter)
            .trim()
            .to_lowercase();
        let field = self.field(Field::InstanceModsFilter, tr("Filter installed"), 240., cx);
        let m = &self.instance_mods;
        let rows: Vec<ModRow> = m
            .list
            .iter()
            .filter(|r| filter.is_empty() || r.name.to_lowercase().contains(&filter))
            .cloned()
            .collect();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .px(px(18.))
            .py(px(14.))
            .child(
                shell::text(night::UI, c(n.ink))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(field);
        let empty = |s: &str| {
            shell::text(night::UI, c(n.muted))
                .px(px(18.))
                .py(px(16.))
                .child(tr(s).to_string())
        };
        let rule = |row: AnyElement| div().child(row);
        let body = if !m.listed() {
            rule(empty("Reading the mods…").into_any_element())
                .child(m.pending_list(&self.content_scroll.handle))
        } else if m.list.is_empty() {
            rule(empty("No mods yet: Add mods finds some for this instance.").into_any_element())
        } else if rows.is_empty() {
            rule(empty("No mod matches.").into_any_element())
        } else {
            let shown = (rows.len(), filter);
            if self.instance_mods.shown != shown {
                self.instance_mods.shown = shown;
                self.instance_mods.cull.reset();
            }
            let (cull, scroll) = (
                self.instance_mods.cull.clone(),
                self.content_scroll.handle.clone(),
            );
            let native_snapshot = rows
                .iter()
                .any(|r| matches!(r.kind, Some((ModKind::Native, _))) && r.has_switch())
                .then(|| self.native_row_snapshot(cx));
            let mods_list = rows
                .iter()
                .any(|r| !r.missing && r.native.is_some())
                .then(|| java::mods_list(&self.mods.home()));
            cull.column(
                &scroll,
                rows.len(),
                0.,
                |_| false,
                |i| {
                    rule(
                        self.mod_row(
                            rows[i].clone(),
                            native_snapshot.as_ref(),
                            mods_list.as_deref(),
                            busy,
                            cx,
                        )
                        .into_any_element(),
                    )
                },
            )
        };
        let native = self.mods.java.is_none()
            && (native_status::asks_for_build(
                self.instance_mods
                    .list
                    .iter()
                    .filter_map(|r| r.native.as_ref()),
            ) || self.instance_mods.list.iter().any(|r| {
                !r.legacy()
                    && r.entry
                        .as_ref()
                        .is_some_and(|e| native_status::is_native_file(&e.file))
            }));
        let build = native.then(|| self.native_build(cx)).flatten();
        let card = plate::cut(
            night::PIXEL_CORNER,
            2,
            // Nearly opaque: a list reads over the sunset.
            Some(alpha(n.card, 0.94)),
        )
        .flex()
        .flex_col()
        .child(header)
        .children(build)
        .child(body);
        (
            actions,
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .children(self.mods_busy_plate())
                .child(card),
        )
    }

    fn mod_row(
        &mut self,
        row: ModRow,
        native_snapshot: Option<&build_mode::NativeRowSnapshot>,
        mods_list: Option<&str>,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let n = t.night;
        let icon = self.mod_icon(
            row.entry.as_ref(),
            row.icon.clone(),
            40.,
            night::RADIUS_CONTROL,
        );
        let chip = row
            .route_chip_id()
            .and_then(|id| native_snapshot.and_then(|snap| self.route_chip_in(id, snap, cx)));
        let controls = if row.missing {
            // A missing file has nothing to switch: its one action is Remove.
            let doomed = row.clone();
            let remove = shell::action(
                SharedString::from(format!("mod-remove-missing-{}", row.file)),
                Action::Raised,
                &t,
            )
            .a11y_name(trf("Remove {name}", &[("name", &row.name)]))
            .child(shell::label(tr("Remove").to_string()));
            div().child(match busy {
                true => remove.opacity(theme::DISABLED),
                false => remove.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.forget_missing_mods(Some(&doomed.file));
                    cx.notify();
                })),
            })
        } else if let Some(native) = &row.native {
            self.native_mod_actions(native, mods_list, busy, cx)
        } else {
            let switch_row = row.clone();
            div().child(
                switch(format!("mod-switch-{}", row.file), row.on, &t).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.switch_mod(&switch_row);
                        cx.notify();
                    },
                )),
            )
        };
        let source = if row.missing {
            tr("File missing").to_string()
        } else if let Some(error) = &row.error {
            error.clone()
        } else if let Some(origin) = row.native.as_ref().and_then(|n| n.origin.as_ref()) {
            trf("from GitHub: {source}", &[("source", &origin.label())])
        } else {
            match &row.entry {
                Some(e) if e.dependency => trf(
                    "{source} · needed by another mod",
                    &[("source", e.source.label())],
                ),
                Some(e) => e.source.label().to_string(),
                None => trf(
                    "Local file · {file}",
                    &[("file", row.file.trim_start_matches("mods/"))],
                ),
            }
        };
        let held = row.entry.as_ref().and_then(|e| self.mods.held_label(e));
        let version = held.unwrap_or(row.version);
        let update = row.entry.as_ref().filter(|_| !row.missing).and_then(|e| {
            let key = (e.source, e.project.clone());
            let offer = self.mods.update_offer(&key)?;
            let (source, id): (SourceId, String) = key;
            let label = match offer.back {
                true => offer.label(),
                false => trf("Update {version}", &[("version", &offer.number)]),
            };
            let chip = div()
                .id(SharedString::from(format!("mod-update-{id}")))
                .flex()
                .flex_none()
                .items_center()
                .h(px(24.))
                .px(px(10.))
                .rounded(px(night::RADIUS_CONTROL))
                .bg(alpha(n.warn, 0.16))
                .cursor_pointer()
                .hover(move |s| s.bg(alpha(n.warn, 0.26)))
                .child(
                    shell::text(night::CAPTION, c(n.warn))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label.clone()),
                );
            let chip = crate::a11y::control(
                SharedString::from(format!("mod-update-{id}")),
                crate::keyboard(chip, &t),
                gpui::Role::Button,
                label,
            );
            Some(match busy {
                true => chip.opacity(theme::DISABLED),
                false => chip.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_install(crate::mods_page::InstallRequest::Installed(
                        source,
                        id.clone(),
                    ));
                    cx.notify();
                })),
            })
        });
        div()
            .flex()
            .items_center()
            .gap(px(14.))
            .px(px(18.))
            .py(px(12.))
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(6.))
                            .child(
                                shell::text(night::UI, c(n.ink))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(row.name.clone()),
                            )
                            .child(shell::text(night::CAPTION, c(n.muted)).child(version)),
                    )
                    .child(
                        shell::text(
                            night::CAPTION,
                            c(if row.missing {
                                n.warn
                            } else if row.error.is_some() {
                                n.danger
                            } else {
                                n.muted
                            }),
                        )
                        .truncate()
                        .child(source),
                    ),
            )
            .children(row.kind.as_ref().map(|(kind, _)| self.kind_badge(*kind)))
            .children(chip)
            .children(self.internals_chip(&row.file, &row.internals))
            .children(update)
            .child(controls)
    }
}

#[cfg(test)]
pub(crate) mod tests;
