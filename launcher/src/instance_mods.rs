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
use crate::plate::alpha;
use crate::shell::{c, Action};
use build_mode::ModKind;
use horizon_launcher::browser::{
    horizon, images, installed, java, modrinth, Kind as PackKind, SourceId,
};
use servers_page::Field;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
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
}

/// How long the native-file fingerprint must stay unchanged before a rescan starts: file
/// writes landing during one would otherwise retrigger a full re-read of every `.hmod`
/// on every draw until they settle (#24532).
const FINGERPRINT_SETTLE: Duration = Duration::from_millis(250);

impl InstanceMods {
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
                            .unwrap_or_else(|_| {
                                (jar.trim_end_matches(".jar").into(), String::new())
                            }),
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

/// Turns a Java instance's jar on or off by renaming it.
fn switch_jar(home: &Path, file: &str, on: bool) -> Result<(), String> {
    horizon_launcher::browser::java_instance::switch_jar(home, file, on)
}

impl Launcher {
    pub(super) fn instance_mods_changed(&mut self) {
        self.instance_mods.invalidate();
        self.instance_mods.cull.reset();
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
    ) -> Div {
        let n = self.theme.night;
        let remote = entry.and_then(|e| self.project_icon(e));
        let tile = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(side))
            .rounded(px(night::RADIUS_CONTROL))
            .overflow_hidden();
        match (remote, local) {
            (Some(path), _) => tile.child(gpui::img(path).size(px(side))),
            (None, Some(image)) => tile.child(gpui::img(image).size(px(side))),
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
        m.fresh.then_some(m.list.len())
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

    pub(super) fn switch_mod(&mut self, row: &ModRow) {
        let home = self.instance_mods.home.clone().unwrap_or_default();
        let java_instance = self.selected_instance().is_some_and(|i| i.java.is_some());
        match &row.entry {
            Some(e) if !java_instance => self.mods_switch(e),
            _ => {
                // switch_jar waits for the home lock, which a background
                // install holds across its download: never block the click
                // handler on it. Try once, like Forget missing does.
                match horizon_launcher::browser::try_lock_home(&home) {
                    Some(_lock) => {
                        self.mods.message = switch_jar(&home, &row.file, !row.on).err().map(Err);
                    }
                    None => {
                        self.mods.message =
                            Some(Err(tr("Wait for the current operation to finish.").into()));
                    }
                }
            }
        }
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
        let rule = |row: AnyElement| {
            div()
                .border_t_1()
                .border_color(alpha(n.stroke, n.rule_alpha))
                .child(row)
        };
        let body = if !m.fresh {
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
            Some((alpha(n.stroke, n.stroke_alpha), 1.)),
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
        let icon = self.mod_icon(row.entry.as_ref(), row.icon.clone(), 40.);
        let chip = row
            .kind
            .as_ref()
            .filter(|(kind, _)| *kind == ModKind::Native)
            // Its menu can turn the mod off: not from a row that may not switch that id.
            .filter(|_| row.has_switch())
            .and_then(|(_, id)| native_snapshot.and_then(|snap| self.route_chip_in(id, snap, cx)));
        let controls = if row.missing {
            // A missing file has nothing to switch: its one action is Remove.
            let doomed = row.clone();
            let remove = shell::action(
                SharedString::from(format!("mod-remove-missing-{}", row.file)),
                Action::Raised,
                &t,
            )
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
        let update = row.entry.as_ref().filter(|_| !row.missing).and_then(|e| {
            let key = (e.source, e.project.clone());
            let number = self.mods.updates.get(&key)?.clone();
            let (source, id): (SourceId, String) = key;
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
                        .child(trf("Update {version}", &[("version", &number)])),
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
                            .child(shell::text(night::CAPTION, c(n.muted)).child(row.version)),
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
mod tests {
    use super::*;

    fn read(home: &Path, java_instance: bool) -> Vec<ModRow> {
        read_reporting(home, java_instance, |_| {}).unwrap()
    }

    #[test]
    fn a_fingerprint_change_defers_rereads_until_it_settles() {
        let mut mods = InstanceMods::default();
        let now = Instant::now();
        // A background fingerprint change starts the settle window.
        mods.observe_fingerprint("a".to_string(), now);
        assert_eq!(mods.settle_remaining(now), Some(FINGERPRINT_SETTLE));
        assert_eq!(
            mods.settle_remaining(now + FINGERPRINT_SETTLE / 2),
            Some(FINGERPRINT_SETTLE - FINGERPRINT_SETTLE / 2)
        );
        assert_eq!(mods.settle_remaining(now + FINGERPRINT_SETTLE), None);
        // Another change restarts the window; explicit invalidation ends it.
        mods.observe_fingerprint("b".to_string(), now + FINGERPRINT_SETTLE / 2);
        assert_eq!(
            mods.settle_remaining(now + FINGERPRINT_SETTLE),
            Some(FINGERPRINT_SETTLE / 2)
        );
        mods.invalidate();
        assert_eq!(mods.settle_remaining(now + FINGERPRINT_SETTLE), None);
        // A toggle or install end calls invalidate() before the next draw observes the new
        // fingerprint; the read stays due immediately until begin_read() consumes the flag.
        let toggle_at = now + FINGERPRINT_SETTLE;
        mods.observe_fingerprint("c".to_string(), toggle_at);
        assert_eq!(mods.settle_remaining(toggle_at), None);
        assert_eq!(mods.begin_read(), "c");
        // After begin_read() consumes force_read, later background writes settle again.
        let later = toggle_at + Duration::from_millis(10);
        mods.observe_fingerprint("d".to_string(), later);
        assert_eq!(mods.settle_remaining(later), Some(FINGERPRINT_SETTLE));
    }

    #[test]
    fn failed_icon_ids_wait_out_the_retry_delay_then_become_due_again() {
        let now = Instant::now();
        let mut icons = ProjectIcons::default();
        let ids = vec!["done".to_string(), "pending".to_string()];
        assert_eq!(icons.todo(ids.clone(), now), ids);
        // The first id's chunk completed (it may have no icon); the rest failed.
        icons.failed(&ids, 1, now);
        assert!(
            icons
                .todo(ids.clone(), now + Duration::from_secs(1))
                .is_empty(),
            "the render a failure triggers must not re-ask at once"
        );
        assert_eq!(
            icons.todo(ids, now + ICON_RETRY_DELAY + Duration::from_secs(1)),
            ["pending"],
            "only the unfinished id is retried, and only after the delay"
        );
    }

    struct TestHome(PathBuf);

    impl TestHome {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            use std::time::{SystemTime, UNIX_EPOCH};

            static NEXT: AtomicU64 = AtomicU64::new(0);
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock is before Unix epoch")
                .as_nanos();
            loop {
                let home = std::env::temp_dir().join(format!(
                    "instance-mods-refresh-{}-{timestamp}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match std::fs::create_dir(&home) {
                    Ok(()) => return Self(home),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => panic!("create test home {}: {error}", home.display()),
                }
            }
        }
    }

    impl Drop for TestHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn package_rows_cache_content_and_code_icons_and_preserve_refusals() {
        use std::io::{Cursor, Write};

        let scratch = TestHome::new();
        let home = &scratch.0;
        std::fs::create_dir_all(home.join("mods")).unwrap();
        std::fs::create_dir_all(home.join(native_mods::INSTALLED)).unwrap();
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 8, image::Rgba([35, 180, 145, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        let pin = "a".repeat(40);
        let mut entries = Vec::new();
        for (id, code, tracked, icon) in [
            ("content", false, true, Some(png.as_slice())),
            ("tracked_code", true, true, Some(png.as_slice())),
            ("local_code", true, false, Some(png.as_slice())),
            ("no_icon", false, true, None),
            ("broken", true, false, Some(b"not a PNG".as_slice())),
        ] {
            let folder = if code { native_mods::INSTALLED } else { "mods" };
            let file = format!("{folder}/{id}.hmod");
            let mut manifest = format!(
                "id = '{id}'\nname = '{id}'\nversion = '1'\napi = '0.2'\ncapabilities = ['registries']\n"
            );
            if code {
                manifest +=
                    &format!("[native]\ngame = '26.3'\nhorizon = '{pin}'\nmixins = '{pin}'\n");
                if id == "tracked_code" || id == "local_code" {
                    manifest = manifest.replace("[native]", &format!(
                        "internals = [{{path = 'horizon_client::game::Game', hash = '{}'}}]\n[native]",
                        "b".repeat(64)
                    ));
                }
            }
            let mut zip = zip::ZipWriter::new(std::fs::File::create(home.join(&file)).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("horizon-mod.toml", options).unwrap();
            zip.write_all(manifest.as_bytes()).unwrap();
            if code {
                zip.start_file("Cargo.toml", options).unwrap();
                zip.write_all(b"[package]\nname = 'other'\nversion = '9'\n")
                    .unwrap();
                zip.start_file("src/lib.rs", options).unwrap();
                zip.write_all(b"pub fn hooks() {}\n").unwrap();
            }
            if let Some(icon) = icon {
                zip.start_file("icon.png", options).unwrap();
                zip.write_all(icon).unwrap();
            }
            zip.finish().unwrap();
            if tracked {
                entries.push(serde_json::from_value(serde_json::json!({"source":"horizon","project":id,"slug":id,"title":id,"kind":"mod","version":"1","number":"1","file":file,"checksum":"","page":""})).unwrap());
            }
        }
        installed::Installed { entries }.save(home).unwrap();
        let rows = read(home, false);
        assert_eq!(rows.len(), 5, "tracked native rows must not be duplicated");
        for id in ["content", "tracked_code", "local_code"] {
            let row = rows.iter().find(|r| r.name == id).unwrap();
            assert!(row.icon.is_some(), "{id} must show its package icon");
            assert!(row.error.is_none(), "{id}: {:?}", row.error);
            let expected: &[&str] = if id == "content" {
                &[]
            } else {
                &["horizon_client::game::Game"]
            };
            assert_eq!(row.internals, expected);
        }
        let no_icon = rows.iter().find(|r| r.name == "no_icon").unwrap();
        assert!(no_icon.icon.is_none() && no_icon.error.is_none());
        let broken = rows.iter().find(|r| r.name == "broken").unwrap();
        assert!(broken.icon.is_none());
        assert!(broken.error.as_ref().unwrap().contains("icon.png"));
        assert!(
            broken.native.is_some(),
            "invalid files must remain removable"
        );
    }

    #[test]
    fn a_retired_hnmod_row_says_why_and_asks_for_no_build() {
        let scratch = TestHome::new();
        let home = &scratch.0;
        let installed = home.join(native_mods::INSTALLED);
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(installed.join("teem_client-0.1.0.hnmod"), b"old format").unwrap();
        let rows = read(home, false);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].error.as_deref(),
            Some("Old format (.hnmod): ask its author to republish it as .hmod")
        );
        assert!(!native_status::asks_for_build(
            rows.iter().filter_map(|r| r.native.as_ref())
        ));
        // No switch, permission prompt or route menu: each could switch `mod.teem_client-0.1.0`.
        assert!(!rows[0].has_switch());
    }

    #[test]
    fn installed_mods_reports_names_before_the_last_package_is_read() {
        let scratch = TestHome::new();
        let home = &scratch.0;
        let dir = home.join(native_mods::INSTALLED);
        std::fs::create_dir_all(&dir).unwrap();
        let entries = (0..70)
            .map(|i| {
                let id = format!("mod{i:02}");
                serde_json::from_value(serde_json::json!({
                    "source": "horizon", "project": id, "slug": id, "title": id,
                    "kind": "mod", "version": "1", "number": "1", "checksum": "", "page": "",
                    "file": format!("horizon-native-mods/{id}.hmod")
                }))
                .unwrap()
            })
            .collect();
        installed::Installed { entries }.save(home).unwrap();

        let mut names = Vec::new();
        let rows = read_reporting(home, false, |name| {
            if names.is_empty() {
                // This package arrives as soon as the first mod is shown.
                std::fs::write(dir.join("mod69.hmod"), b"present").unwrap();
            }
            names.push(name.to_owned());
        })
        .unwrap();
        assert_eq!(names.len(), 70);
        assert_eq!(rows.len(), 70);
        assert!(
            !rows.iter().find(|r| r.name == "mod69").unwrap().missing,
            "the first mod was only reported after all 70 packages had been read"
        );
    }

    #[test]
    fn native_mod_changes_during_read_trigger_a_fresh_read() {
        let scratch = TestHome::new();
        let home = &scratch.0;
        let installed = home.join(native_mods::INSTALLED);
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(installed.join("first.hmod"), b"unreadable").unwrap();

        let mut mods = InstanceMods {
            home: Some(home.clone()),
            ..InstanceMods::default()
        };
        mods.observe_fingerprint(native_status::fingerprint(home, None), Instant::now());
        assert!(!mods.fresh);
        let read_fingerprint = mods.begin_read();
        let old_list = read(home, false);
        assert_eq!(old_list.len(), 1);

        std::fs::write(installed.join("second.hmod"), b"unreadable").unwrap();
        mods.observe_fingerprint(native_status::fingerprint(home, None), Instant::now());
        assert!(!mods.fresh);
        assert!(mods.reading, "the first read must still be pending");

        mods.complete_read(home, &read_fingerprint, old_list);
        let another_read_needed = !mods.fresh && !mods.reading;
        if another_read_needed {
            let read_fingerprint = mods.begin_read();
            mods.complete_read(home, &read_fingerprint, read(home, false));
        }
        let final_files: Vec<_> = mods.list.iter().map(|row| row.file.as_str()).collect();
        let final_listing_is_fresh = mods.fresh
            && final_files.contains(&"horizon-native-mods/first.hmod")
            && final_files.contains(&"horizon-native-mods/second.hmod");
        assert!(
            another_read_needed && final_listing_is_fresh,
            "a native change during a read must leave another read needed and deliver both files; another_read_needed={another_read_needed}, fresh={}, files={final_files:?}",
            mods.fresh
        );
    }

    #[test]
    fn a_failed_read_is_reported_and_retried_after_invalidation() {
        let scratch = TestHome::new();
        let home = &scratch.0;
        std::fs::write(home.join("mod-browser.json"), "{").unwrap();
        let error = read_reporting(home, true, |_| {}).err().unwrap();
        assert!(error.contains("mod-browser.json"), "{error}");

        let mut mods = InstanceMods {
            home: Some(home.clone()),
            ..InstanceMods::default()
        };
        // A Java instance's fingerprint names its manifest and jars, so a
        // repaired manifest is a change even with no launcher action.
        mods.observe_fingerprint(java_fingerprint(home), Instant::now());
        let read_fingerprint = mods.begin_read();
        assert_eq!(
            mods.fail_read(home, &read_fingerprint, error.clone()),
            Some(error.clone())
        );
        assert!(!mods.fresh && !mods.reading);
        assert_eq!(mods.failed.as_deref(), Some(error.as_str()));
        assert!(mods.list.is_empty());

        std::fs::write(home.join("mod-browser.json"), "{\"entries\":[]}").unwrap();
        assert_ne!(java_fingerprint(home), mods.fingerprint);
        mods.observe_fingerprint(java_fingerprint(home), Instant::now());
        assert!(mods.failed.is_none(), "a changed fingerprint retries");

        let read_fingerprint = mods.begin_read();
        mods.complete_read(
            home,
            &read_fingerprint,
            read_reporting(home, true, |_| {}).unwrap(),
        );
        assert!(mods.fresh && mods.failed.is_none());
    }

    #[test]
    fn horizon_mods_include_local_native_files_without_duplicating_registry_rows() {
        let home =
            std::env::temp_dir().join(format!("instance-native-mods-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(native_mods::INSTALLED)).unwrap();
        for id in ["local", "registry"] {
            std::fs::write(
                home.join(native_mods::INSTALLED).join(format!("{id}.hmod")),
                b"unreadable",
            )
            .unwrap();
        }
        let entry: installed::Entry = serde_json::from_value(serde_json::json!({"source":"horizon","project":"registry","slug":"registry","title":"Registry mod","kind":"mod","version":"1","number":"1","file":"horizon-native-mods/registry.hmod","checksum":"","page":""})).unwrap();
        installed::Installed {
            entries: vec![entry],
        }
        .save(&home)
        .unwrap();
        java::set_enabled(&home, "local", false).unwrap();
        java::set_enabled(&home, "registry", true).unwrap();
        let rows = read(&home, false);
        let seen: Vec<_> = rows
            .iter()
            .map(|r| (r.name.as_str(), r.on, r.native.is_some()))
            .collect();
        assert_eq!(
            seen,
            [("local", false, true), ("Registry mod", true, false)]
        );
        assert!(
            read(&home, true).is_empty(),
            "native mods stay out of Java instances"
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    fn entry(project: &str, file: &str) -> installed::Entry {
        serde_json::from_value(serde_json::json!({"source":"horizon","project":project,"slug":project,"title":project,"kind":"mod","version":"1","number":"1","file":file,"checksum":"","page":""})).unwrap()
    }

    /// A name the system refuses with an error other than "not found".
    fn unreadable_name() -> String {
        if cfg!(windows) {
            "horizon-mods/bad?name.hmod".into()
        } else {
            format!("horizon-mods/{}.hmod", "n".repeat(300))
        }
    }

    #[test]
    fn a_row_whose_file_is_not_found_is_missing_and_any_other_error_fails() {
        let scratch = TestHome::new();
        let home = &scratch.0;
        std::fs::create_dir_all(home.join("horizon-mods")).unwrap();
        installed::Installed {
            entries: vec![
                entry("gone", "horizon-mods/gone.hmod"),
                entry("refused", &unreadable_name()),
            ],
        }
        .save(home)
        .unwrap();
        let rows = read(home, false);
        let gone = rows.iter().find(|r| r.name == "gone").unwrap();
        assert!(gone.missing && gone.error.is_none(), "{:?}", gone.error);
        let refused = rows.iter().find(|r| r.name == "refused").unwrap();
        assert!(!refused.missing, "only NotFound counts as missing");
        assert!(
            refused.error.is_some(),
            "another error keeps the failed row"
        );
    }

    /// Every path under `home` and each file's bytes, but the list and the lock beside it.
    fn tree(home: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
        let mut seen = Vec::new();
        let mut todo = vec![home.to_path_buf()];
        while let Some(dir) = todo.pop() {
            for f in std::fs::read_dir(dir).unwrap().flatten() {
                let path = f.path();
                let name = path.strip_prefix(home).unwrap().to_path_buf();
                if name == Path::new("mod-browser.json") || name == Path::new(".mod-browser.lock") {
                    continue;
                }
                if path.is_dir() {
                    todo.push(path);
                    seen.push((name, None));
                } else {
                    seen.push((name, Some(std::fs::read(&path).unwrap())));
                }
            }
        }
        seen.sort();
        seen
    }

    #[test]
    fn selection_ticks_unticks_and_prunes_rows_that_left_the_list() {
        let scratch = TestHome::new();
        let home = &scratch.0;
        let mods = home.join("horizon-mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("alpha.hmod"), b"alpha").unwrap();
        std::fs::write(mods.join("beta.hmod"), b"beta").unwrap();
        let rows = read(home, false);
        assert_eq!(rows.len(), 2);
        let mut selected = HashSet::new();
        toggle_selected(&mut selected, &rows[0].file);
        toggle_selected(&mut selected, &rows[1].file);
        toggle_selected(&mut selected, &rows[1].file);
        assert_eq!(selected, HashSet::from([rows[0].file.clone()]));
        // A ticked row that left the list drops out; the rest stays ticked.
        toggle_selected(&mut selected, &rows[1].file);
        assert_eq!(
            prune_selected(&selected, &rows[..1]),
            HashSet::from([rows[0].file.clone()])
        );
        assert!(prune_selected(&selected, &[]).is_empty());
    }

    #[test]
    fn pruning_one_of_two_selected_disarms_remove_confirmation() {
        let scratch = TestHome::new();
        let home = &scratch.0;
        let dir = home.join("horizon-mods");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("alpha.hmod"), b"alpha").unwrap();
        std::fs::write(dir.join("beta.hmod"), b"beta").unwrap();
        let rows = read(home, false);
        let mut mods = InstanceMods {
            home: Some(home.clone()),
            list: rows.clone(),
            selected: HashSet::from([rows[0].file.clone(), rows[1].file.clone()]),
            confirm_remove_selected: true,
            ..InstanceMods::default()
        };
        let fingerprint = mods.fingerprint.clone();
        mods.complete_read(home, &fingerprint, rows[..1].to_vec());
        assert!(!mods.confirm_remove_selected);
        assert_eq!(mods.selected, HashSet::from([rows[0].file.clone()]));
    }

    #[test]
    fn selected_missing_row_becoming_present_disarms_remove_confirmation() {
        let scratch = TestHome::new();
        let home = &scratch.0;
        let back = entry("back", "horizon-mods/back.hmod");
        installed::Installed {
            entries: vec![back],
        }
        .save(home)
        .unwrap();
        let missing = read(home, false);
        assert!(missing[0].missing);
        std::fs::create_dir_all(home.join("horizon-mods")).unwrap();
        std::fs::write(home.join("horizon-mods/back.hmod"), b"back").unwrap();
        let present = read(home, false);
        assert!(!present[0].missing);
        let file = missing[0].file.clone();
        let mut mods = InstanceMods {
            home: Some(home.clone()),
            list: missing,
            selected: HashSet::from([file.clone()]),
            confirm_remove_selected: true,
            ..InstanceMods::default()
        };
        mods.complete_read(home, "", present);
        assert!(!mods.confirm_remove_selected);
        assert_eq!(mods.selected, HashSet::from([file]));
    }

    #[test]
    fn untick_disarms_confirmation_only_for_a_selected_file() {
        let mut mods = InstanceMods::default();
        mods.selected.insert("mods/a.jar".to_string());
        mods.confirm_remove_selected = true;
        mods.untick("mods/b.jar");
        assert!(mods.confirm_remove_selected);
        assert_eq!(mods.selected, HashSet::from(["mods/a.jar".to_string()]));
        mods.untick("mods/a.jar");
        assert!(!mods.confirm_remove_selected);
        assert!(mods.selected.is_empty());
    }

    #[test]
    fn java_rows_resolve_the_actual_file_of_a_disabled_jar() {
        let scratch = TestHome::new();
        let home = &scratch.0;
        let dir = home.join("mods");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("zeta-1.0.jar"), b"not a zip").unwrap();
        std::fs::write(dir.join("alpha-2.0.jar.disabled"), b"not a zip").unwrap();
        let rows = read(home, true);
        let disabled = rows.iter().find(|r| r.name == "alpha-2.0").unwrap();
        assert_eq!(
            (disabled.file.as_str(), disabled.on, disabled.actual_file()),
            (
                "mods/alpha-2.0.jar",
                false,
                "mods/alpha-2.0.jar.disabled".to_string()
            )
        );
        let enabled = rows.iter().find(|r| r.name == "zeta-1.0").unwrap();
        assert_eq!(
            (enabled.file.as_str(), enabled.on, enabled.actual_file()),
            ("mods/zeta-1.0.jar", true, "mods/zeta-1.0.jar".to_string())
        );
    }

    #[test]
    fn remove_missing_drops_only_missing_entries_and_touches_no_mod_file() {
        let scratch = TestHome::new();
        let home = &scratch.0;
        let mods = home.join("horizon-mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("kept.hmod"), b"kept").unwrap();
        std::fs::write(mods.join("stray.hmod"), b"stray").unwrap();
        std::fs::write(
            home.join("horizon-mods.txt"),
            "mod.gone:true
",
        )
        .unwrap();
        let kept = entry("kept", "horizon-mods/kept.hmod");
        let refused = entry("refused", &unreadable_name());
        installed::Installed {
            entries: vec![
                entry("gone", "horizon-mods/gone.hmod"),
                kept.clone(),
                refused.clone(),
            ],
        }
        .save(home)
        .unwrap();
        let rows = read(home, false);
        let all: Vec<&ModRow> = rows.iter().collect();
        let before = tree(home);

        let done = forget_missing(home, &all);
        assert_eq!(
            (done.dropped, done.changed, done.first_error),
            (1, vec![], None)
        );
        assert_eq!(
            installed::Installed::load(home).unwrap().entries,
            [kept, refused.clone()]
        );
        assert_eq!(tree(home), before, "no file is written, moved or deleted");
        assert_eq!(
            forget_missing(home, &all),
            Forgotten {
                changed: vec!["gone".into()],
                ..Forgotten::default()
            },
            "an entry already gone is not removed twice"
        );
        // Another error than "not found" keeps the entry, whatever the row said.
        assert_eq!(installed::forget_missing(home, &refused), Ok(false));
        assert_eq!(installed::Installed::load(home).unwrap().entries.len(), 2);
    }

    #[test]
    fn a_missing_row_whose_file_comes_back_keeps_the_file_and_its_entry() {
        let scratch = TestHome::new();
        let home = &scratch.0;
        let mods = home.join("horizon-mods");
        std::fs::create_dir_all(&mods).unwrap();
        let back = entry("back", "horizon-mods/back.hmod");
        installed::Installed {
            entries: vec![back.clone()],
        }
        .save(home)
        .unwrap();
        let rows = read(home, false);
        assert!(rows[0].missing);
        // The drive or the file returns between the list's read and the click.
        std::fs::write(mods.join("back.hmod"), b"back").unwrap();

        let done = forget_missing(home, &[&rows[0]]);
        assert_eq!(
            (done.dropped, done.changed, done.first_error),
            (0, vec!["back".to_string()], None)
        );
        assert_eq!(std::fs::read(mods.join("back.hmod")).unwrap(), b"back");
        assert_eq!(installed::Installed::load(home).unwrap().entries, [back]);
    }

    #[test]
    fn a_hmod_copied_by_hand_into_horizon_mods_is_listed_with_its_switch() {
        use std::io::Write;
        let scratch = TestHome::new();
        let home = &scratch.0;
        let folder = home.join(horizon_platform::mod_package::mod_list::DIR);
        std::fs::create_dir_all(&folder).unwrap();
        // The file name isn't the id: the on/off list is keyed by the manifest's. A copy with a
        // tracked mod's id and two copies with one id switch nothing; the unreadable native
        // `ruby.hmod` below gives no id, so the valid `ruby` copy keeps its switch.
        for (file, id) in [
            ("tracked", "tracked"),
            ("my-build", "handmade"),
            ("copy-of-tracked", "tracked"),
            ("valid-ruby", "ruby"),
            ("twin-a", "twin"),
            ("twin-b", "twin"),
        ] {
            let mut zip = zip::ZipWriter::new(
                std::fs::File::create(folder.join(format!("{file}.hmod"))).unwrap(),
            );
            zip.start_file("horizon-mod.toml", zip::write::SimpleFileOptions::default())
                .unwrap();
            let manifest = format!(
                "id = '{id}'\nname = '{id}'\nversion = '1.4'\napi = '0.2'\ncapabilities = ['registries']\n"
            );
            zip.write_all(manifest.as_bytes()).unwrap();
            zip.finish().unwrap();
        }
        let entry: installed::Entry = serde_json::from_value(serde_json::json!({"source":"horizon","project":"tracked","slug":"tracked","title":"Tracked mod","kind":"mod","version":"1","number":"1.4","file":"horizon-mods/tracked.hmod","checksum":"","page":""})).unwrap();
        installed::Installed {
            entries: vec![entry],
        }
        .save(home)
        .unwrap();
        // Unreadable, so its id is only its file name: it keeps its build role, not a switch.
        let native = home.join(native_mods::INSTALLED);
        std::fs::create_dir_all(&native).unwrap();
        std::fs::write(native.join("ruby.hmod"), b"unreadable").unwrap();
        std::fs::write(home.join("horizon-mods.txt"), "mod.handmade:true\n").unwrap();
        let rows = read(home, false);
        let seen: Vec<_> = rows
            .iter()
            .map(|r| {
                (
                    r.file.as_str(),
                    r.on,
                    r.kind.as_ref().map(|(kind, _)| *kind),
                    r.native_id(),
                    r.has_switch(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                (
                    "horizon-mods/my-build.hmod",
                    true,
                    Some(ModKind::Content),
                    None,
                    true
                ),
                (
                    "horizon-native-mods/ruby.hmod",
                    false,
                    Some(ModKind::Native),
                    Some("ruby"),
                    false
                ),
                (
                    "horizon-mods/valid-ruby.hmod",
                    false,
                    Some(ModKind::Content),
                    None,
                    true
                ),
                (
                    "horizon-mods/copy-of-tracked.hmod",
                    false,
                    Some(ModKind::Content),
                    None,
                    false
                ),
                (
                    "horizon-mods/tracked.hmod",
                    false,
                    Some(ModKind::Content),
                    None,
                    true
                ),
                (
                    "horizon-mods/twin-a.hmod",
                    false,
                    Some(ModKind::Content),
                    None,
                    false
                ),
                (
                    "horizon-mods/twin-b.hmod",
                    false,
                    Some(ModKind::Content),
                    None,
                    false
                ),
            ]
        );
        let local = rows[0]
            .native
            .as_ref()
            .expect("removable like a local native file");
        assert!(local.origin.is_none());
        assert!(
            !native_status::asks_for_build(
                rows.iter()
                    .filter_map(|r| r.native.as_ref())
                    .filter(|n| !n.native())
            ),
            "a content mod needs no native build"
        );
    }

    #[test]
    fn a_java_instance_lists_its_jars_on_and_off() {
        let home = std::env::temp_dir().join(format!("instance-mods-{}", std::process::id()));
        let mods = home.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("zeta-1.0.jar"), b"not a zip").unwrap();
        std::fs::write(mods.join("alpha-2.0.jar.disabled"), b"not a zip").unwrap();
        std::fs::write(mods.join("notes.txt"), b"").unwrap();
        let rows = read(&home, true);
        let seen: Vec<_> = rows.iter().map(|r| (r.name.as_str(), r.on)).collect();
        assert_eq!(seen, [("alpha-2.0", false), ("zeta-1.0", true)]);
        switch_jar(&home, "mods/alpha-2.0.jar", true).unwrap();
        assert!(read(&home, true).iter().all(|r| r.on));
        let _ = std::fs::remove_dir_all(&home);
    }
}
