//! The Mods page: its tabs are the kinds (mods, modpacks, resource packs, shader packs, data
//! packs). Search Horizon's own registry for what was made for Horizon, or Modrinth for
//! resource packs, shader packs and data packs (a Java instance's supported files
//! always come from Modrinth, for its version), see where each comes
//! from and how well it runs (a Java mod's jar is checked first; a Horizon mod says whether it is
//! signed and what it may do), install it with its checksum checked, turn Horizon mods on and
//! off, and update or remove what was installed (`horizon_launcher::browser`). Imported modpacks
//! are listed on its Modpacks tab.
mod actions;
mod install;
mod installed_cull;
mod view;
use super::line_edit::{self, Key, LineEdit};
use super::*;
use horizon_launcher::browser::{
    self, horizon, installed, java, java_instance, Kind as PackKind, Project, Query, SourceId,
    Support,
};
use horizon_launcher::modpacks;
use horizon_launcher::native_status;
use horizon_port_pack::check::Check;
use java_instance::Target;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

/// The kinds, as the Mods page's tabs: name and icon.
const KINDS: [(PackKind, &str, &str); 5] = [
    (PackKind::Mod, "Mods", "box"),
    (PackKind::Modpack, "Modpacks", "archive"),
    (PackKind::ResourcePack, "Resource packs", "image"),
    (PackKind::Shader, "Shader packs", "zap"),
    (PackKind::DataPack, "Data packs", "notes"),
];
/// Java mods checked at once.
const CHECKING: usize = 2;
const PAGE: usize = 20;
const DEFAULT_SCAN_PAGES: usize = 3;
const SOURCES: [(SourceId, &str); 2] = [
    (SourceId::Horizon, "Horizon"),
    (SourceId::Modrinth, "Modrinth"),
];

#[path = "glass_mods.rs"]
mod glass_mods;

pub(super) use install::{auto_update, auto_update_at_play, AutoTarget};

pub(super) enum Event {
    /// A search's answer, for the search it was (stale answers are dropped) at that offset.
    Found(u64, usize, Result<browser::SearchPage, String>),
    /// The game's description arrived after that search went without it: the page is asked again.
    Described(u64, usize),
    Progress(String, f32),
    Done(Result<String, String>, bool, Option<PathBuf>),
    ConfirmPack {
        title: String,
        reason: String,
        action: &'static str,
        reply: Sender<bool>,
    },
    UpdateApplied(PathBuf, (SourceId, String)),
    Updates(u64, HashMap<(SourceId, String), UpdateOffer>),
    /// A Java mod's check: its jar read, or why it couldn't be.
    Checked((SourceId, String), Result<Box<Check>, String>),
    /// The search generation spans all pages, including when More beats a download.
    About(Weak<()>, String, Option<Box<horizon::fit::About>>),
    /// Registry files taken down that the launcher turned off.
    TakenDown(Vec<String>),
    /// What the automatic updates did (`horizon::auto`).
    AutoUpdated(Vec<String>),
    /// A project page's part, an image or a filter's values (`mods_project`).
    Loaded(super::mods_project::Loaded),
    /// A search token expires on query change, close or instance/build change.
    Palette(Weak<()>, Vec<Project>, HashMap<String, horizon::fit::Offer>),
}

pub(super) struct UpdateOffer {
    installed_version: String,
    offer: installed::Offer,
}

/// Where a Java mod's check is.
pub(super) enum Checking {
    Running,
    Done(Box<Check>),
    Failed(String),
}

pub(super) enum InstallRequest {
    Browse(Box<Project>),
    Earlier(Box<Project>, Box<horizon::fit::Offer>),
    /// A companion package reached from its primary's page: installed as its
    /// own kind, whatever tab is open.
    Companion(Box<Project>),
    Palette(Box<Project>),
    Installed(SourceId, String),
}

impl InstallRequest {
    pub(super) fn item(&self) -> (SourceId, &str) {
        match self {
            Self::Browse(p) | Self::Earlier(p, _) | Self::Companion(p) | Self::Palette(p) => {
                (p.source, &p.id)
            }
            Self::Installed(source, id) => (*source, id),
        }
    }

    pub(super) fn display_name(&self) -> &str {
        match self {
            Self::Browse(p) | Self::Earlier(p, _) | Self::Companion(p) | Self::Palette(p)
                if !p.title.trim().is_empty() =>
            {
                p.title.trim()
            }
            Self::Browse(p) | Self::Earlier(p, _) | Self::Companion(p) | Self::Palette(p) => &p.id,
            Self::Installed(_, id) => id,
        }
    }
}

pub(super) struct Mods {
    pub(super) kind: PackKind,
    pub(super) source: SourceId,
    text: LineEdit,
    focus: FocusHandle,
    pub(super) focused: bool,
    pub(super) everything: bool,
    /// Which search is the current one; answers for older ones are dropped.
    search: u64,
    /// The submitted page, including filters and offset, for More and Try again.
    submitted: Option<Query>,
    searching: bool,
    searched: bool,
    results: Vec<Project>,
    results_list: cull::Cull,
    installed_list: cull::Cull,
    pub(super) report_list: cull::Cull,
    pub(super) page: usize,
    pub(super) total: Option<usize>,
    next_offset: Option<usize>,
    /// True only while a fresh default search is scanning past empty pages;
    /// cleared once results land or the user chooses an explicit page.
    auto_scan: bool,
    error: Option<String>,
    /// The failed search's own words are shown under its plain message.
    pub(super) error_details: bool,
    pub(super) installed: Vec<installed::Entry>,
    /// The registry native mods' versions the player picked on their Versions tab, by id
    /// (`horizon::chosen`), read with `installed`.
    pub(super) chosen: std::collections::BTreeMap<String, String>,
    /// The Horizon the selected instance played when its updates were last looked for.
    pub(super) checked_for: Option<String>,
    loaded: bool,
    /// Whether the page searched for the instance as it is (its version and loader).
    asked: bool,
    instance_id: Option<String>,
    /// The game folder the browser installs into and lists: the selected instance's.
    home: Option<PathBuf>,
    /// The selected Java instance's version and loader: its mods and resource packs are the
    /// source's own files for them, put in as they are.
    pub(super) java: Option<Target>,
    /// Its worlds (folder, name), the last played first, and the one data packs go into.
    worlds: Vec<(PathBuf, String)>,
    world: Option<PathBuf>,
    world_picker_open: bool,
    /// The project being installed, and the line and fraction of its download.
    pub(super) busy: Option<(String, String, f32)>,
    pub(super) message: Option<Result<String, String>>,
    /// The last auto-update or takedown report: while it is the message, it stays on the page
    /// to be read rather than passing as a toast.
    report: Option<String>,
    updates: HashMap<(SourceId, String), installed::Offer>,
    update_check: u64,
    /// When the last check was asked for, then when it was answered.
    update_checked: Instant,
    /// Clear stale offers now, then start one check on the next tick.
    update_pending: bool,
    /// Generation of the latest background installed-list reload: results
    /// of older reloads are dropped.
    reload_gen: u64,
    /// A reload was asked for while the home lock was busy: the next tick
    /// runs it in the background instead of blocking the draw on it.
    pub(super) reload_pending: bool,
    confirm_remove: Option<String>,
    /// The project the glass look's detail card shows; the first result when none is.
    pub(super) picked: Option<String>,
    /// The project the glass detail card showed last.
    pub(super) shown: Option<Project>,
    /// An install awaiting explicit native-code consent, before any download.
    /// The selected instance's native build state, the mods it would build again
    /// (`native_status::unbuilt`), and the `native_status::fingerprint` they were read for: read
    /// again only when that changes.
    pub(super) native_state: std::cell::RefCell<Option<crate::build_mode::NativeStateMemo>>,
    /// Native routes read by a worker for this instance's files, consent and game version.
    pub(super) native_routes: std::cell::RefCell<Option<crate::build_mode::RouteMemo>>,
    /// What updating the native mods to a newer installed game would do, read in the background.
    pub(super) native_update: std::cell::RefCell<Option<crate::build_mode::UpdateMemo>>,
    /// The update the player chose to stay off (its memo key): its summary isn't shown again.
    pub(super) update_stayed: std::cell::RefCell<Option<String>>,
    /// Installed wasm declarations, reread only when the instance's files or enable list change.
    /// The mod whose route menu is open.
    pub(super) route_open: Option<String>,
    /// The instance and the mods whose compile failed in the last stop: their chips say so until
    /// the next build attempt, whatever the player chose.
    pub(super) unbuilt: Option<(String, Vec<String>)>,
    native_files: std::cell::RefCell<Option<(String, Vec<native_status::Installed>)>>,
    /// Whether any tracked file asks for a native build, by the same key as `native_files`:
    /// telling an old-format `.hmod` apart reads the archive, never on each draw.
    tracked_native: std::cell::RefCell<Option<(String, bool)>>,
    /// Dependency statuses of the installed entries, by a key of the entries themselves:
    /// computing them reads each mod's `.hmod`, never on each draw.
    dep_statuses: std::cell::RefCell<Option<(String, Vec<installed::DependencyStatus>)>>,
    /// Java mods' checks, by source and project.
    pub(super) checks: HashMap<(SourceId, String), Checking>,
    /// Missing while checking; None when the registry could not be read.
    about: HashMap<String, Option<horizon::fit::About>>,
    discovery: Arc<()>,
    pub(super) palette_offers: HashMap<String, horizon::fit::Offer>,
    /// The project page, filters and images.
    pub(super) browse: super::mods_project::Browse,
    pub(super) tx: Sender<Event>,
    rx: Receiver<Event>,
}

impl Mods {
    pub(super) fn held_label(&self, entry: &installed::Entry) -> Option<String> {
        self.updates
            .get(&(entry.source, entry.project.clone()))?
            .held_label()
    }

    pub(super) fn update_offer(&self, key: &(SourceId, String)) -> Option<&installed::Offer> {
        self.updates.get(key).filter(|o| o.held_by.is_none())
    }

    pub(super) fn reset_lists(&self) {
        self.results_list.reset();
        self.installed_list.reset();
        self.report_list.reset();
    }

    /// Dependency statuses of the installed entries, recomputed only when the entries
    /// (or the instance) change: reading each entry's `.hmod` for its manifest
    /// dependencies must not happen on each draw.
    pub(super) fn dep_statuses(&self) -> Vec<installed::DependencyStatus> {
        let home = self.home();
        let java_instance = self.java.is_some();
        let mods_list = (!java_instance).then(|| java::mods_list(&home));
        let key = format!(
            "{}|{}|{}",
            home.display(),
            java_instance,
            self.installed
                .iter()
                .map(|e| {
                    let missing = installed::file_missing(&home, e);
                    let on = if e.kind != browser::Kind::Mod {
                        true
                    } else if java_instance {
                        java_instance::is_on(&home, e)
                    } else {
                        horizon::mod_id(e).is_some_and(|id| {
                            java::is_enabled_in(mods_list.as_deref().unwrap_or(""), id)
                        })
                    };
                    format!(
                        "{:?}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
                        e.source,
                        e.project,
                        e.slug,
                        e.kind.label(),
                        e.version,
                        e.file,
                        e.checksum,
                        e.required_deps.join(","),
                        on,
                        missing,
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        );
        let mut memo = self.dep_statuses.borrow_mut();
        if memo.as_ref().is_none_or(|(k, _)| *k != key) {
            let statuses =
                installed::entries_dependency_status(&home, &self.installed, java_instance);
            *memo = Some((key, statuses));
        }
        memo.as_ref().unwrap().1.clone()
    }

    /// The game folder installs go into: the selected instance's, once the page has read it.
    /// Reads what the browser installed in the game folder again, with the versions picked.
    /// Callers that already hold `try_lock_home` on this thread may use this
    /// directly (the load's lock is then re-entrant and cannot block);
    /// everyone else goes through `Launcher::reload_installed_async`.
    pub(super) fn reload_installed(&mut self) {
        let home = self.home();
        // A background reload started before this one must not restore a removed holder.
        self.reload_gen += 1;
        self.apply_installed(installed::Installed::load(&home));
        self.chosen = horizon::chosen(&home);
    }

    fn apply_installed(&mut self, list: Result<installed::Installed, String>) {
        let entries = match list {
            Ok(list) => list.entries,
            Err(e) => {
                self.message = Some(Err(e));
                Vec::new()
            }
        };
        // Changing one Java mod can change the pins on otherwise unchanged rows.
        let is_mod = |e: &&installed::Entry| e.kind == PackKind::Mod;
        if self.java.is_some()
            && self
                .installed
                .iter()
                .filter(is_mod)
                .ne(entries.iter().filter(is_mod))
        {
            self.request_update_check();
        }
        self.installed = entries;
    }

    pub(super) fn switch_java(&mut self, home: &Path, e: &installed::Entry, on: bool) {
        let result = java_instance::set_on(home, e, on);
        if result.is_ok() && !e.pinned_deps.is_empty() {
            self.request_update_check();
        }
        self.message = result.transpose();
    }

    pub(super) fn request_update_check(&mut self) {
        self.updates.clear();
        self.recheck_updates();
    }

    /// Looks again on the next tick. The offers shown stay until the new ones arrive.
    fn recheck_updates(&mut self) {
        self.update_check += 1;
        self.update_checked = Instant::now();
        self.update_pending = true;
    }

    /// A launcher left open offers what the registry got since, as often as it reads its list.
    fn recheck_stale_updates(&mut self) {
        if self.java.is_none() && self.update_checked.elapsed() >= horizon::FRESH {
            self.recheck_updates();
        }
    }

    pub(super) fn home(&self) -> PathBuf {
        self.home.clone().unwrap_or_else(backend::game_home)
    }

    /// Reads the instance's worlds again; the world picked for data packs stays when it is
    /// still there, else the last played.
    fn read_worlds(&mut self) {
        self.worlds = horizon_launcher::worlds::list(&self.home())
            .into_iter()
            .map(|w| (w.path, w.name))
            .collect();
        if !self
            .worlds
            .iter()
            .any(|(p, _)| Some(p) == self.world.as_ref())
        {
            self.world = self.worlds.first().map(|(p, _)| p.clone());
        }
    }

    fn selected_world(&self) -> Option<&(PathBuf, String)> {
        let selected = self.world.as_ref()?;
        self.worlds.iter().find(|(path, _)| path == selected)
    }

    /// Whether the Modpacks tab is open (the sidebar marks the pack shown there).
    pub(super) fn on_modpacks(&self) -> bool {
        self.kind == PackKind::Modpack
    }

    pub(super) fn new(cx: &mut App) -> Self {
        let (tx, rx) = channel();
        let page = std::env::var("HORIZON_LAUNCHER_PAGE");
        let kind = match page.as_deref() {
            Ok("modpacks") => PackKind::Modpack,
            Ok("resourcepacks") => PackKind::ResourcePack,
            Ok("shaders") => PackKind::Shader,
            Ok("datapacks") => PackKind::DataPack,
            _ => PackKind::Mod,
        };
        Self {
            kind,
            source: source_for(kind),
            text: LineEdit::new(String::new(), 100, 40),
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            focused: false,
            everything: false,
            search: 0,
            submitted: None,
            searching: false,
            searched: false,
            results: Vec::new(),
            results_list: cull::Cull::default(),
            installed_list: cull::Cull::default(),
            report_list: cull::Cull::default(),
            page: 0,
            total: None,
            next_offset: None,
            auto_scan: true,
            error: None,
            error_details: false,
            installed: Vec::new(),
            chosen: Default::default(),
            checked_for: None,
            loaded: false,
            asked: false,
            instance_id: None,
            home: None,
            java: None,
            worlds: Vec::new(),
            world: None,
            world_picker_open: false,
            busy: None,
            message: None,
            report: None,
            native_state: Default::default(),
            native_routes: Default::default(),
            native_update: Default::default(),
            update_stayed: Default::default(),
            route_open: None,
            unbuilt: None,
            native_files: Default::default(),
            tracked_native: Default::default(),
            dep_statuses: Default::default(),
            updates: HashMap::new(),
            update_check: 0,
            update_checked: Instant::now(),
            update_pending: false,
            reload_gen: 0,
            reload_pending: false,
            confirm_remove: None,
            picked: None,
            shown: None,
            checks: HashMap::new(),
            about: HashMap::new(),
            discovery: Arc::default(),
            palette_offers: HashMap::new(),
            browse: Default::default(),
            tx,
            rx,
        }
    }

    pub(super) fn note_focus(&mut self, window: &Window) {
        self.focused = self.focus.is_focused(window);
    }

    pub(super) fn entry(&self, p: &Project) -> Option<&installed::Entry> {
        self.installed
            .iter()
            .find(|e| e.source == p.source && e.project == p.id)
    }

    /// The Java instance `kind` goes into as files, when one is selected.
    pub(super) fn java_for(&self, kind: PackKind) -> Option<&Target> {
        self.java.as_ref().filter(|t| t.takes(kind))
    }

    pub(super) fn source(&self) -> SourceId {
        browse_source(self.kind, self.source, self.java.as_ref())
    }

    fn install_kind(&self, request: &InstallRequest) -> Option<PackKind> {
        match request {
            InstallRequest::Browse(p) if p.kind == self.kind && p.source == self.source() => {
                Some(p.kind)
            }
            // A provider opened from a modpack page is still a mod. Only the
            // currently open project can install across the tab boundary.
            InstallRequest::Browse(p) | InstallRequest::Earlier(p, _)
                if self.source() == SourceId::Horizon
                    && p.source == SourceId::Horizon
                    && p.kind == PackKind::Mod
                    && self
                        .browse
                        .open
                        .as_ref()
                        .is_some_and(|o| o.project.id == p.id) =>
            {
                Some(p.kind)
            }
            InstallRequest::Palette(p)
                if p.kind == PackKind::Mod && p.source == SourceId::Horizon =>
            {
                Some(p.kind)
            }
            // A companion installs as its own kind (a shader companion of a
            // mod, say), from its primary's page: the open tab is not its.
            InstallRequest::Companion(p) if p.source == SourceId::Horizon => Some(p.kind),
            InstallRequest::Installed(source, id) => self
                .installed
                .iter()
                .find(|e| e.source == *source && e.project == *id)
                .map(|e| e.kind),
            _ => None,
        }
    }

    /// Whether the results are the one project the search named (`#pvc-plus`), not a search's.
    fn named(&self) -> bool {
        self.submitted
            .as_ref()
            .is_some_and(|query| self.source().named(&query.text).is_some())
    }

    fn new_query(&self) -> Query {
        let everything = self.everything && self.source() != SourceId::Horizon;
        match self.java_for(self.kind) {
            Some(target) => Query {
                offset: 0,
                limit: PAGE,
                ..target.search(self.text.text(), self.kind, &self.browse.filters)
            },
            None => Query {
                everything,
                offset: 0,
                limit: PAGE,
                filters: self.browse.filters.clone(),
                ..Query::new(self.text.text(), self.kind)
            },
        }
    }

    /// Asks page `offset`, whatever asks: a check still running for an earlier request, this page's
    /// or another's, may have judged without the game's description.
    fn begin_page(&mut self, offset: usize) -> Option<Query> {
        self.submitted.as_ref()?;
        self.forget_offers();
        self.results_list.reset();
        let query = self.submitted.as_mut()?;
        query.offset = offset;
        self.asked = true;
        self.search += 1;
        self.searching = true;
        self.error = None;
        Some(query.clone())
    }

    /// Only the filtered default pack browser may advance on its own.
    fn filtered_pack_defaults(&self) -> bool {
        self.can_show_everything()
            && self
                .submitted
                .as_ref()
                .is_some_and(|query| query.text.is_empty() && !query.everything)
    }

    /// Drops what the running check found and whatever it still sends.
    fn forget_offers(&mut self) {
        self.discovery = Arc::default();
        self.about.clear();
    }

    pub(super) fn refresh_language(&mut self) {
        for about in self.about.values_mut().flatten() {
            about.refresh_language();
        }
        self.results_list.reset();
        if let Some(open) = &mut self.browse.open {
            if let Some(Some(about)) = &mut open.about {
                about.refresh_language();
            }
            open.version_list.reset();
        }
    }

    /// One project's answer from the check started as `search`; a replaced check's is dropped.
    fn found_about(&mut self, search: &Weak<()>, id: String, about: Option<horizon::fit::About>) {
        if search.upgrade().is_some() {
            // The search could have started in a different language.
            self.about.insert(
                id,
                about.map(|mut about| {
                    about.refresh_language();
                    about
                }),
            );
            self.results_list.reset();
        }
    }

    fn start_search(&mut self, keep: bool) {
        self.forget_offers();
        let query = self.new_query();
        self.page = 0;
        self.auto_scan = true;
        if !keep {
            self.results.clear();
            self.total = None;
            self.next_offset = None;
            self.results_list.reset();
        }
        self.installed_list.reset();
        self.submitted = Some(query);
    }

    fn select_page(&mut self, page: usize) -> usize {
        self.page = page;
        self.auto_scan = false;
        self.picked = None;
        if self.submitted.is_none() {
            let query = self.new_query();
            self.submitted = Some(query);
        }
        page.saturating_mul(PAGE)
    }

    fn finish_page(
        &mut self,
        offset: usize,
        page: browser::SearchPage,
    ) -> (Option<usize>, Vec<Project>) {
        let found = page.projects;
        self.next_offset = page.next_offset;
        self.total = page.total;
        self.page = offset / PAGE;
        self.results = found.clone();
        self.results_list.reset();
        self.error = None;
        let next = self.next_default_page();
        if next.is_none() {
            self.auto_scan = false;
        }
        (next, found)
    }

    fn next_default_page(&self) -> Option<usize> {
        if !self.auto_scan {
            return None;
        }
        let offset = self.next_offset?;
        (offset < PAGE * DEFAULT_SCAN_PAGES
            && self.filtered_pack_defaults()
            && self.shown().is_empty())
        .then_some(offset)
    }

    fn reset_browse_context(&mut self) {
        self.everything = false;
        self.browse.filters = Default::default();
        self.reset_search();
    }

    fn reset_search(&mut self) {
        self.forget_offers();
        self.asked = false;
        self.browse.open = None;
        self.world_picker_open = false;
        self.picked = None;
        self.shown = None;
        self.search += 1;
        self.submitted = None;
        self.searching = false;
        self.searched = false;
        self.error = None;
        self.page = 0;
        self.total = None;
        self.next_offset = None;
        self.auto_scan = true;
        self.results.clear();
        self.results_list.reset();
    }

    fn set_target(
        &mut self,
        instance_id: Option<String>,
        home: Option<PathBuf>,
        java: Option<Target>,
    ) -> bool {
        let changed = self.instance_id != instance_id || self.home != home || self.java != java;
        if changed {
            self.reset_browse_context();
            self.update_check += 1;
            self.palette_offers.clear();
            self.instance_id = instance_id;
            self.home = home;
            self.java = java;
        }
        changed
    }

    fn set_kind(&mut self, kind: PackKind) -> bool {
        if self.kind == kind {
            return false;
        }
        self.kind = kind;
        self.source = source_for(kind);
        self.reset_browse_context();
        if kind == PackKind::DataPack {
            self.read_worlds();
        }
        true
    }

    fn set_build(&mut self, plays: Option<String>) -> bool {
        if self.checked_for == plays {
            return false;
        }
        self.checked_for = plays;
        if self.can_filter_build() {
            self.reset_search();
        }
        true
    }

    /// Keep the last card across an empty search within the current browse context.
    fn picked_project(&mut self) -> Option<Project> {
        let shown = self.shown();
        let mut listed = shown.iter().map(|&i| &self.results[i]);
        let found = self
            .picked
            .as_ref()
            .and_then(|id| listed.clone().find(|p| &p.id == id))
            .or(listed.next())
            .cloned();
        if let Some(p) = found {
            self.shown = Some(p.clone());
            return Some(p);
        }
        self.shown.clone().filter(|p| {
            self.searched
                && !self.filtered_pack_defaults()
                && !self.searching
                && self.error.is_none()
                && p.kind == self.kind
                && p.source == self.source()
        })
    }

    fn can_show_everything(&self) -> bool {
        self.source() == SourceId::Modrinth && self.java.is_none() && self.kind != PackKind::Shader
    }

    fn about_result(&self, p: &Project) -> Option<&Option<horizon::fit::About>> {
        if p.source != SourceId::Horizon {
            return None;
        }
        self.browse
            .open
            .as_ref()
            .filter(|open| open.project.source == p.source && open.project.id == p.id)
            .and_then(|open| open.about.as_ref())
            .or_else(|| self.about.get(&p.id))
    }

    pub(super) fn about(&self, p: &Project) -> Option<&horizon::fit::About> {
        self.about_result(p)?.as_ref()
    }

    pub(super) fn fit_label(&self, p: &Project) -> Option<&'static str> {
        if p.source != SourceId::Horizon || p.kind != PackKind::Mod || p.blocked.is_some() {
            return None;
        }
        Some(match self.about_result(p) {
            None => tr("Checking"),
            Some(None) => tr("Unchecked"),
            Some(Some(about)) if about.checking => tr("Checking"),
            Some(Some(about)) => about.verdict.label(),
        })
    }

    fn can_filter_build(&self) -> bool {
        self.source() == SourceId::Horizon
            && self.java.is_none()
            && matches!(
                self.kind,
                PackKind::Mod | PackKind::Modpack | PackKind::Shader
            )
    }

    /// Whether a mod's check is still to come before it can be installed.
    pub(super) fn checking(&self, p: &Project) -> bool {
        if p.kind == PackKind::Mod && p.source == SourceId::Horizon {
            return p.blocked.is_none()
                && self
                    .about_result(p)
                    .is_none_or(|about| about.as_ref().is_some_and(|a| a.checking));
        }
        self.java_for(p.kind).is_none()
            && p.kind == PackKind::Mod
            && p.source != SourceId::Horizon
            && matches!(
                self.checks.get(&(p.source, p.id.clone())),
                None | Some(Checking::Running)
            )
            && p.support().installable()
    }

    /// The results listed, by index into `results` (#18071).
    pub(super) fn shown(&self) -> Vec<usize> {
        let show_blocked = self.can_filter_build() && !self.browse.filters.works_on;
        let every = self.everything || show_blocked || self.named();
        // Registry gaps stay visible while being checked and on failure: the player can
        // inspect the target and the other releases even when Install isn't available.
        // One that turned out not to fit leaves, unless the player lifts the filter.
        shown(&self.results, every, |p| {
            let ruled_out = self.browse.filters.works_on
                && self
                    .about(p)
                    .is_some_and(|a| a.verdict == horizon::fit::Verdict::Incompatible);
            if p.kind == PackKind::Mod
                && !ruled_out
                && p.source == SourceId::Horizon
                && can_install_in(p.kind, p.source, self.java.as_ref())
            {
                p.support()
            } else {
                self.support(p)
            }
        })
    }

    /// Flips Show everything. Its checks go too: `everything` picks which file a check reads.
    pub(super) fn toggle_everything(&mut self) {
        self.everything = !self.everything;
        if !self.everything {
            self.browse.filters.game_version = None;
            if self.kind == PackKind::ResourcePack {
                self.browse.filters.categories.retain(|tag| tag != "modded");
            }
        }
        self.checks.clear();
    }

    /// How well a result runs: a Java mod's from its check once it has one. In a Java
    /// instance, a result was searched for its version and loader: installing checks the file.
    pub(super) fn support(&self, p: &Project) -> Support {
        if !can_install_in(p.kind, p.source, self.java.as_ref()) {
            return Support::No(
                tr("This pack cannot be installed in the selected instance.").into(),
            );
        }
        if self.java_for(p.kind).is_some() {
            return match &p.blocked {
                Some(why) => Support::No(why.clone()),
                None => Support::Works,
            };
        }
        let metadata = p.support();
        if p.kind == PackKind::Mod && p.source == SourceId::Horizon && metadata.installable() {
            return match self.about(p) {
                Some(about)
                    if about
                        .offer
                        .as_ref()
                        .and_then(horizon::fit::Offer::earlier_release)
                        .is_some() =>
                {
                    Support::Partial(
                        tr("Horizon checks the older release before installing it.").into(),
                    )
                }
                Some(about) if about.offer.is_some() => match about.verdict {
                    horizon::fit::Verdict::Untested => Support::Partial(
                        tr("The next build tries it, and switches it off if that fails.").into(),
                    ),
                    _ => Support::Works,
                },
                Some(about) if about.verdict == horizon::fit::Verdict::Incompatible => {
                    Support::No(trf("{mod} doesn't fit this game.", &[("mod", &p.title)]))
                }
                _ if self.checking(p) => Support::No(tr("Checking…").into()),
                _ => Support::No(
                    tr("Horizon couldn't verify this release against the selected build.").into(),
                ),
            };
        }
        if p.kind != PackKind::Mod || !metadata.installable() {
            return metadata;
        }
        match self.checks.get(&(p.source, p.id.clone())) {
            Some(Checking::Done(c)) => java::support_of(c),
            Some(Checking::Failed(e)) => {
                Support::Partial(trf("Not checked: {error}", &[("error", e)]))
            }
            _ => Support::Partial(tr("Checking its jar…").into()),
        }
    }

    pub(super) fn needs_pack_review(&self, p: &Project) -> bool {
        reviews_resource_pack(p.kind, p.source, self.java.as_ref())
    }

    pub(super) fn pagination(&self) -> Option<Pagination> {
        let pages = total_pages(self.total, PAGE);
        let has_next = self.next_offset.is_some();
        let show = self.page > 0 || has_next || pages.is_some_and(|n| n > 1);
        if !show {
            return None;
        }
        let can_prev = self.page > 0 && !self.searching;
        let can_next = !self.searching && has_next && pages.is_none_or(|n| self.page + 1 < n);
        let items = pages.map(|n| page_items(self.page, n)).unwrap_or_default();
        let indicator = pagination_indicator(self.page, pages, self.total);
        Some(Pagination {
            page: self.page,
            can_prev,
            can_next,
            items,
            indicator,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PageItem {
    /// 0-indexed page number.
    Page(usize),
    Ellipsis,
}

pub(super) struct Pagination {
    pub(super) page: usize,
    pub(super) can_prev: bool,
    pub(super) can_next: bool,
    pub(super) items: Vec<PageItem>,
    pub(super) indicator: String,
}

/// Total number of pages for `total` items at `page_size` items per page.
pub(super) fn total_pages(total: Option<usize>, page_size: usize) -> Option<usize> {
    let total = total?;
    if page_size == 0 {
        return None;
    }
    Some(total.div_ceil(page_size).max(1))
}

/// Smart ellipsis page window for 0-indexed `current` out of `total_pages`.
/// Produces at most 7 items (e.g. `1 … 4 [5] 6 … 12`) and never replaces a single page with `…`.
pub(super) fn page_items(current: usize, total_pages: usize) -> Vec<PageItem> {
    if total_pages == 0 {
        return Vec::new();
    }
    if total_pages <= 7 {
        return (0..total_pages).map(PageItem::Page).collect();
    }
    let current = current.min(total_pages - 1);
    let last = total_pages - 1;
    let mut out = Vec::with_capacity(7);
    if current <= 2 {
        out.extend([0, 1, 2, 3].into_iter().map(PageItem::Page));
        out.push(PageItem::Ellipsis);
        out.push(PageItem::Page(last));
    } else if current >= total_pages - 3 {
        out.push(PageItem::Page(0));
        out.push(PageItem::Ellipsis);
        out.extend((total_pages - 4..total_pages).map(PageItem::Page));
    } else {
        out.push(PageItem::Page(0));
        if current == 3 {
            out.push(PageItem::Page(1));
        } else {
            out.push(PageItem::Ellipsis);
        }
        out.push(PageItem::Page(current - 1));
        out.push(PageItem::Page(current));
        out.push(PageItem::Page(current + 1));
        if current == total_pages - 4 {
            out.push(PageItem::Page(total_pages - 2));
        } else {
            out.push(PageItem::Ellipsis);
        }
        out.push(PageItem::Page(last));
    }
    out
}

pub(super) fn pagination_indicator(
    page: usize,
    total_pages: Option<usize>,
    total: Option<usize>,
) -> String {
    let current = (page + 1).to_string();
    match (total_pages, total) {
        (Some(pages), Some(total)) if total > 0 => trf(
            "Page {page} of {pages} ({total})",
            &[
                ("page", &current),
                ("pages", &pages.to_string()),
                ("total", &total.to_string()),
            ],
        ),
        (Some(pages), _) => trf(
            "Page {page} of {pages}",
            &[("page", &current), ("pages", &pages.to_string())],
        ),
        (None, _) => trf("Page {page}", &[("page", &current)]),
    }
}

/// The indices of `results` to list: with Show everything off, what doesn't run in Horizon
/// stays out. A Modrinth mod's verdict comes from its jar check after the search, so the search
/// alone can't leave these out; `results` keeps every row, as paging counts on it.
fn shown(
    results: &[Project],
    everything: bool,
    support: impl Fn(&Project) -> Support,
) -> Vec<usize> {
    (0..results.len())
        .filter(|&i| everything || support(&results[i]).installable())
        .collect()
}

/// `51404735` → `51.4M`.
fn count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// A registry project's rating: five pixel stars, the mean's nearest whole number of them lit, the
/// mean and how many; then its GitHub stars ([`github_stars`]). "No ratings yet" only when it has
/// neither; None while the ratings aren't known and it has no GitHub stars.
pub(super) fn stars(id: &str, t: &theme::Theme) -> Option<Div> {
    let github = github_stars(id, t);
    let row = div().flex().items_center().gap(px(2.));
    let row = match horizon::rating(id) {
        Some(Some(r)) => {
            let lit = r.average.round() as usize;
            row.children((0..5).map(|i| {
                blocks::icon(
                    "star",
                    12.,
                    if i < lit {
                        t.warn
                    } else {
                        t.muted.opacity(0.6)
                    },
                )
            }))
            .child(div().ml(px(4.)).child(format!(
                "{:.1} ({})",
                r.average,
                count(r.count)
            )))
        }
        Some(None) if github.is_none() => row.text_color(t.muted).child(tr("No ratings yet")),
        _ => row,
    };
    match github {
        Some(g) => Some(row.gap(px(8.)).child(g)),
        None if horizon::rating(id).is_some() => Some(row),
        None => None,
    }
}

/// A registry project's GitHub stars: GitHub's mark, a star and how many, as its repository
/// shows them; None when it has none (`horizon::github_stars`).
pub(super) fn github_stars(id: &str, t: &theme::Theme) -> Option<Div> {
    let n = horizon::github_stars(id)?;
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .text_color(t.muted)
            .child(blocks::icon("glass/github", 12., t.muted))
            .child(blocks::icon("star", 12., t.warn))
            .child(count(n)),
    )
}

/// A checksum as the page shows it: the algorithm and the first and last hex digits.
fn short_sum(checksum: &str) -> String {
    let (algo, hex) = checksum.split_once(':').unwrap_or(("", checksum));
    if hex.len() <= 20 {
        return checksum.to_string();
    }
    format!("{algo} {}…{}", &hex[..12], &hex[hex.len() - 8..])
}

fn source_for(kind: PackKind) -> SourceId {
    match kind {
        PackKind::ResourcePack | PackKind::DataPack => SourceId::Modrinth,
        PackKind::Mod | PackKind::Modpack | PackKind::Shader => SourceId::Horizon,
    }
}

fn switches(kind: PackKind, java: bool) -> bool {
    !java
        && matches!(
            kind,
            PackKind::ResourcePack | PackKind::Shader | PackKind::DataPack
        )
}

fn browse_source(kind: PackKind, picked: SourceId, java: Option<&Target>) -> SourceId {
    match java {
        Some(target) if target.takes(kind) => SourceId::Modrinth,
        Some(_) => SourceId::Horizon,
        None if switches(kind, false) => picked,
        None => source_for(kind),
    }
}

fn can_install_in(kind: PackKind, source: SourceId, java: Option<&Target>) -> bool {
    match (java, kind) {
        (Some(_), PackKind::Shader) => false,
        (Some(_), PackKind::Mod | PackKind::ResourcePack) => source != SourceId::Horizon,
        (Some(_), PackKind::Modpack | PackKind::DataPack) => source == SourceId::Horizon,
        (None, _) => true,
    }
}

fn reviews_resource_pack(kind: PackKind, source: SourceId, java: Option<&Target>) -> bool {
    java.is_none() && kind == PackKind::ResourcePack && source == SourceId::Modrinth
}

/// Whether a done line fits the toast whole: one line, short enough not to be cut off in the
/// top bar. A longer result (a modpack's summary and what it left off) stays on the page.
pub(crate) fn toasts(done: &str) -> bool {
    !done.contains('\n') && done.chars().count() <= 80
}

#[cfg(test)]
mod tests;
