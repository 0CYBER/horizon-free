//! The Mods page: its tabs are the kinds (mods, modpacks, resource packs, shader packs, data
//! packs). Search Horizon's own registry for what was made for Horizon, or Modrinth for
//! resource packs, shader packs and data packs (a Java instance's supported files
//! always come from Modrinth, for its version), see where each comes
//! from and how well it runs (a Java mod's jar is checked first; a Horizon mod says whether it is
//! signed and what it may do), install it with its checksum checked, turn Horizon mods on and
//! off, and update or remove what was installed (`horizon_launcher::browser`). Imported modpacks
//! are listed on its Modpacks tab.
mod installed_cull;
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

fn current_offers(
    found: HashMap<(SourceId, String), UpdateOffer>,
    installed: &installed::Installed,
) -> HashMap<(SourceId, String), installed::Offer> {
    found
        .into_iter()
        .filter_map(|((source, id), offer)| {
            installed
                .find(source, &id)
                .filter(|entry| entry.version == offer.installed_version)
                .map(|_| ((source, id), offer.offer))
        })
        .collect()
}

/// Whether Update all updates `entry`.
fn goes_forward(
    updates: &HashMap<(SourceId, String), installed::Offer>,
    entry: &installed::Entry,
) -> bool {
    updates
        .get(&(entry.source, entry.project.clone()))
        .is_some_and(|offer| !offer.back)
}

fn confirm_pack(tx: &Sender<Event>, title: String, reason: &str, action: &'static str) -> bool {
    let (reply, answer) = channel();
    tx.send(Event::ConfirmPack {
        title,
        reason: reason.to_owned(),
        action,
        reply,
    })
    .is_ok()
        && answer.recv().unwrap_or(false)
}

/// Whether to put the older version `number` in place of `old`, all in the title: Linux's dialog
/// cuts a long detail off.
fn go_back_question(old: &installed::Entry, number: &str) -> String {
    trf(
        "Go back from {mod} {installed} to {version}? This can lose what {installed} added to your worlds, such as its blocks and items.",
        &[
            ("mod", old.title.as_str()),
            ("installed", old.number.as_str()),
            ("version", number),
        ],
    )
}

/// Installs with `put`, which stops where a mod would go back to an older version: `ask`
/// decides about each, and only what the player agreed to is
/// replaced. `offered` is the step back that was asked for, known before anything is downloaded.
fn install_asking(
    offered: Option<(&installed::Entry, &str)>,
    ask: &dyn Fn(&installed::Entry, &str) -> bool,
    put: &dyn Fn(horizon::Refusal<'_>) -> Result<Vec<installed::Entry>, String>,
) -> Result<Vec<installed::Entry>, String> {
    let mut agreed: Vec<(String, String)> = Vec::new();
    let mut next = offered.map(|(old, to)| (old.clone(), to.to_owned()));
    loop {
        if let Some((old, to)) = next.take() {
            if !ask(&old, &to) {
                return Err(tr("Installation canceled.").into());
            }
            agreed.push((old.project, to));
        }
        let stopped = std::cell::RefCell::new(None);
        let done = put(&|old, to| {
            if agreed
                .iter()
                .any(|(id, number)| *id == old.project && number == to)
            {
                return None;
            }
            *stopped.borrow_mut() = Some((old.clone(), to.to_owned()));
            Some(horizon::only_older(old, to))
        });
        next = stopped.into_inner();
        if next.is_none() {
            return done;
        }
    }
}

/// The save folder distinguishes worlds with the same in-game name.
fn world_picker_folder(path: &Path) -> String {
    let folder = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    trf("Folder: {folder}", &[("folder", &folder)])
}

fn world_picker_text(name: &str, folder: &str, t: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .child(
            text(theme::LABEL)
                .text_color(t.ink)
                .truncate()
                .child(name.to_owned()),
        )
        .child(
            text(theme::CAPTION)
                .text_color(t.muted)
                .truncate()
                .child(folder.to_owned()),
        )
}

/// Where a Java mod's check is.
pub(super) enum Checking {
    Running,
    Done(Box<Check>),
    Failed(String),
}

pub(super) enum InstallRequest {
    Browse(Box<Project>),
    /// A companion package reached from its primary's page: installed as its
    /// own kind, whatever tab is open.
    Companion(Box<Project>),
    Palette(Box<Project>),
    Installed(SourceId, String),
}

impl InstallRequest {
    pub(super) fn item(&self) -> (SourceId, &str) {
        match self {
            Self::Browse(p) | Self::Companion(p) | Self::Palette(p) => (p.source, &p.id),
            Self::Installed(source, id) => (*source, id),
        }
    }

    pub(super) fn display_name(&self) -> &str {
        match self {
            Self::Browse(p) | Self::Companion(p) | Self::Palette(p)
                if !p.title.trim().is_empty() =>
            {
                p.title.trim()
            }
            Self::Browse(p) | Self::Companion(p) | Self::Palette(p) => &p.id,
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
    pub(super) updates: HashMap<(SourceId, String), installed::Offer>,
    update_check: u64,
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
        match installed::Installed::load(&home) {
            Ok(list) => self.installed = list.entries,
            Err(e) => {
                self.installed.clear();
                self.message = Some(Err(e));
            }
        }
        self.chosen = horizon::chosen(&home);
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
            InstallRequest::Browse(p)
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
        if let Some(open) = &self.browse.open {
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

    pub(super) fn about(&self, p: &Project) -> Option<&horizon::fit::About> {
        (p.source == SourceId::Horizon)
            .then(|| self.about.get(&p.id)?.as_ref())
            .flatten()
    }

    pub(super) fn fit_label(&self, p: &Project) -> Option<&'static str> {
        if p.source != SourceId::Horizon || p.kind != PackKind::Mod || p.blocked.is_some() {
            return None;
        }
        Some(match self.about.get(&p.id) {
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
                && (!self.about.contains_key(&p.id) || self.about(p).is_some_and(|a| a.checking));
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

impl Launcher {
    /// Opens the Mods page on its Modpacks tab, with the pack `slug` open when given (the
    /// sidebar's packs and its + button).
    pub(super) fn show_modpack(&mut self, slug: Option<String>) {
        self.go(Page::Mods);
        if slug.is_some() {
            self.pack_open = slug;
            self.mods.report_list.reset();
        }
        if self.mods.set_kind(PackKind::Modpack) && self.mods.loaded {
            self.mods_search(0);
        }
    }

    /// Called with the launcher's other work: what the background sent.
    pub(super) fn mods_tick(
        &mut self,
        window: gpui::AnyWindowHandle,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut changed = false;
        let mut next_page = None;
        let mut described = None;
        let mut to_check = Vec::new();
        let mut loaded = Vec::new();
        let mut done = false;
        let mut installed_registry_pack = None;
        if self.mods.reload_pending {
            self.reload_installed_async(cx);
        }
        while let Ok(event) = self.mods.rx.try_recv() {
            changed = true;
            let m = &mut self.mods;
            match event {
                Event::Palette(search, mut found, offers) => {
                    // A follow-latest update can land even outside the Mods page.
                    if search.strong_count() == 0 {
                        continue;
                    }
                    self.mods_load();
                    found.retain(|project| {
                        offers.contains_key(&project.id) || self.mods.entry(project).is_some()
                    });
                    if self
                        .palette
                        .as_mut()
                        .is_some_and(|p| p.accept_mods(&search, found))
                    {
                        self.mods.palette_offers = offers;
                    }
                }
                Event::Found(search, offset, result) if search == m.search => {
                    m.searching = false;
                    m.searched = true;
                    match result {
                        Ok(page) => {
                            let (next, found) = m.finish_page(offset, page);
                            next_page = next;
                            to_check.extend(found);
                        }
                        Err(e) => {
                            if offset == 0 {
                                m.results.clear();
                                m.next_offset = None;
                                m.total = None;
                                m.results_list.reset();
                            }
                            m.error = Some(e);
                        }
                    }
                }
                Event::Found(..) => {}
                Event::Described(search, offset) => {
                    if search == m.search && !m.searching {
                        described = Some(offset);
                    }
                }
                Event::Progress(line, f) => {
                    if let Some(busy) = &mut m.busy {
                        busy.1 = line;
                        busy.2 = f;
                    }
                }
                Event::Done(result, modpack, registry_pack) => {
                    done = true;
                    m.busy = None;
                    if let Ok(said) = &result {
                        crate::glass_toast::say(said.clone());
                        if registry_pack.is_some() {
                            installed_registry_pack = registry_pack;
                        }
                    }
                    m.message = Some(result);
                    m.reload_pending = true;
                    m.installed_list.reset();
                    if modpack {
                        // The Modpacks page reads its list again.
                        self.packs_loaded = None;
                    }
                }
                Event::ConfirmPack {
                    title,
                    reason,
                    action,
                    reply,
                } => {
                    match cx.update_window(window, |_, window, cx| {
                        window.prompt(
                            gpui::PromptLevel::Warning,
                            &title,
                            Some(&reason),
                            &[tr("Cancel"), action],
                            cx,
                        )
                    }) {
                        Ok(answer) => cx
                            .spawn(async move |_, _| {
                                let _ = reply.send(matches!(answer.await, Ok(1)));
                            })
                            .detach(),
                        Err(_) => {
                            let _ = reply.send(false);
                        }
                    }
                }
                Event::UpdateApplied(home, key) => {
                    if m.home() == home {
                        m.updates.remove(&key);
                    }
                }
                Event::Updates(check, found) if check == m.update_check => {
                    // The checked load waits for the home lock, which an
                    // install holds across its download: read it in the
                    // background and apply only if home and generation
                    // are still the ones this check was made for.
                    let home = m.home();
                    let task = cx.background_executor().spawn(async move {
                        let current = installed::Installed::load(&home).unwrap_or_else(|e| {
                            eprintln!("{e}");
                            installed::Installed::default()
                        });
                        (home, current)
                    });
                    cx.spawn(async move |this, cx| {
                        let (home, current) = task.await;
                        let _ = this.update(cx, |this, cx| {
                            if this.mods.update_check == check && this.mods.home() == home {
                                this.mods.updates = current_offers(found, &current);
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                Event::Updates(..) => {}
                Event::Checked(key, result) => {
                    let state = match result {
                        Ok(c) => Checking::Done(c),
                        Err(e) => Checking::Failed(e),
                    };
                    m.checks.insert(key, state);
                    // A row may leave the list (`shown`): measure them again (`cull`).
                    m.results_list.reset();
                }
                Event::Loaded(l) => loaded.push(l),
                Event::About(search, id, about) => m.found_about(&search, id, about.map(|a| *a)),
                Event::AutoUpdated(lines) => {
                    if !lines.is_empty() {
                        done = true;
                        m.report = Some(lines.join("\n"));
                        m.message = m.report.clone().map(Ok);
                        m.reload_pending = true;
                        m.installed_list.reset();
                    }
                }
                Event::TakenDown(lines) => {
                    done = true;
                    m.report = Some(lines.join("\n"));
                    m.message = m.report.clone().map(Ok);
                    m.reload_pending = true;
                    m.installed_list.reset();
                }
            }
        }
        if let Some(work) = installed_registry_pack {
            self.reload_instances();
            self.open_registry_pack_home(&work);
        }
        // `HORIZON_LAUNCHER_PROJECT=<slug>` (with `HORIZON_LAUNCHER_PAGE=mods`): opens that
        // project's page once a search finds it, for screenshots. Once per run, kept in a flag
        // rather than by removing the variable: `remove_var` races `getenv` on the download, check
        // and keyring threads running by now (unsound, and `unsafe` from edition 2024).
        static PROJECT_OPENED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if self.mods.browse.open.is_none()
            && !PROJECT_OPENED.load(std::sync::atomic::Ordering::Relaxed)
        {
            if let Ok(want) = std::env::var("HORIZON_LAUNCHER_PROJECT") {
                if let Some(p) = self
                    .mods
                    .results
                    .iter()
                    .find(|p| p.id == want || p.slug == want)
                    .cloned()
                {
                    PROJECT_OPENED.store(true, std::sync::atomic::Ordering::Relaxed);
                    self.mods_open(p);
                }
            }
        }
        if let Some(offset) = next_page.or(described) {
            self.fetch_mods_page(offset);
        }
        self.mods_check(to_check);
        if done {
            self.recheck_held();
            // Home may already have read these lists before the browser installed a pack.
            self.world_packs.reread();
            self.game_packs.stale();
        }
        for l in loaded {
            self.mods_loaded(l);
        }
        if self.mods.reload_pending {
            self.reload_installed_async(cx);
        }
        changed
    }

    pub(super) fn mods_search(&mut self, offset: usize) {
        self.mods_search_keeping(offset, false);
    }

    /// Searches; with `keep`, the rows already listed stay on screen until the new ones arrive,
    /// so the page doesn't shrink (and the scroll doesn't jump to the top) while it waits.
    pub(super) fn mods_search_keeping(&mut self, offset: usize, keep: bool) {
        if offset == 0 {
            self.mods.start_search(keep);
        }
        self.fetch_mods_page(offset);
    }

    /// Switches to 0-indexed `page`, replacing the current results and resetting the scroll to top.
    pub(super) fn mods_go_page(&mut self, page: usize) {
        let offset = self.mods.select_page(page);
        self.content_scroll
            .handle
            .set_offset(gpui::point(px(0.), px(0.)));
        self.fetch_mods_page(offset);
    }

    fn retry_mods_page(&mut self) {
        if let Some(query) = &self.mods.submitted {
            self.fetch_mods_page(query.offset);
        }
    }

    fn fetch_mods_page(&mut self, offset: usize) {
        let instance = self.selected_instance().cloned();
        let m = &mut self.mods;
        let source = m.source();
        let Some(mut query) = m.begin_page(offset) else {
            return;
        };
        let (tx, search) = (m.tx.clone(), m.search);
        let java = m.java_for(m.kind).filter(|_| m.named()).cloned();
        let discovery = Arc::downgrade(&m.discovery);
        let retained = (source == SourceId::Horizon)
            .then(|| m.shown.as_ref().map(|p| p.id.clone()))
            .flatten();
        std::thread::spawn(move || {
            let instance = instance.or_else(|| {
                (source == SourceId::Horizon).then(horizon_launcher::instances::selected)
            });
            let _game = instance
                .as_ref()
                .filter(|_| source == SourceId::Horizon)
                .map(|i| horizon_launcher::game_shader_api::for_home(&i.home));
            if let Some(i) = &instance {
                query.for_instance(source, i);
            }
            let undescribed = (source == SourceId::Horizon)
                .then(horizon::wasm::undescribed)
                .flatten();
            let result = browser::source(source)
                .ok_or_else(|| trf("{source} isn't set up.", &[("source", source.label())]))
                .and_then(|s| {
                    let mut page = s.search_page(&query)?;
                    if let Some(target) = &java {
                        target.mark(&mut page.projects, |p| s.versions(p));
                    }
                    Ok(page)
                });
            let ids: Vec<_> = match (&result, source) {
                (Ok(page), SourceId::Horizon) if page.projects.is_empty() => {
                    // picked_project keeps the last card. Its previous worker expired
                    // with the old query, so this search owns its check as well.
                    retained.into_iter().collect()
                }
                (Ok(page), SourceId::Horizon) => {
                    page.projects.iter().map(|p| p.id.clone()).collect()
                }
                _ => Vec::new(),
            };
            let sent = tx.send(Event::Found(search, offset, result)).is_ok();
            if let Some(version) = undescribed.filter(|_| sent) {
                // Beside the page, which neither waits for it nor fails with it.
                let tx = tx.clone();
                std::thread::spawn(move || {
                    if horizon::wasm::describe(&version) {
                        let _ = tx.send(Event::Described(search, offset));
                    }
                });
            }
            if !sent || ids.is_empty() || discovery.strong_count() == 0 {
                return;
            }
            let browser = horizon::fit::Browser::new(
                instance.as_ref().filter(|_| query.kind == PackKind::Mod),
            )
            .ok();
            let mut gaps = Vec::new();
            for id in ids {
                if discovery.strong_count() == 0 {
                    return;
                }
                let about = browser.as_ref().and_then(|b| b.about(&id, false));
                if about.as_ref().is_some_and(|a| a.checking) {
                    gaps.push(id.clone());
                }
                if tx
                    .send(Event::About(discovery.clone(), id, about.map(Box::new)))
                    .is_err()
                {
                    return;
                }
            }
            // Publish all the local answers before a slow download can hold up the page.
            if let Some(browser) = browser.as_ref().filter(|_| !gaps.is_empty()) {
                browser.prepare();
            }
            for id in gaps {
                if discovery.strong_count() == 0 {
                    break;
                }
                let about = browser.as_ref().and_then(|b| b.about(&id, true));
                if tx
                    .send(Event::About(discovery.clone(), id, about.map(Box::new)))
                    .is_err()
                {
                    break;
                }
            }
        });
    }

    /// Checks the registry mod `project`, opened from another one's page, as its search would
    /// have: without an answer its page offers nothing.
    pub(super) fn check_opened(&self, project: &Project) {
        let m = &self.mods;
        let check = project.source == SourceId::Horizon && project.kind == PackKind::Mod;
        if !check || m.about.contains_key(&project.id) {
            return;
        }
        let (tx, id) = (m.tx.clone(), project.id.clone());
        let discovery = Arc::downgrade(&m.discovery);
        let instance = self.selected_instance().cloned();
        std::thread::spawn(move || {
            let instance = instance.unwrap_or_else(horizon_launcher::instances::selected);
            let _game = horizon_launcher::game_shader_api::for_home(&instance.home);
            let browser = horizon::fit::Browser::new(Some(&instance)).ok();
            let about = browser.as_ref().and_then(|b| b.about(&id, false));
            let gap = about.as_ref().is_some_and(|a| a.checking);
            let _ = tx.send(Event::About(
                discovery.clone(),
                id.clone(),
                about.map(Box::new),
            ));
            if let Some(browser) = browser.filter(|_| gap && discovery.strong_count() > 0) {
                browser.prepare();
                let _ = tx.send(Event::About(
                    discovery,
                    id.clone(),
                    browser.about(&id, true).map(Box::new),
                ));
            }
        });
    }

    /// Reads the registry's index again when something installed came from it, and turns off
    /// what it took down since (`horizon::turn_off_revoked`).
    fn mods_taken_down(&mut self) {
        if !self
            .mods
            .installed
            .iter()
            .any(|e| e.source == SourceId::Horizon)
        {
            return;
        }
        let tx = self.mods.tx.clone();
        let home = self.mods.home();
        std::thread::spawn(move || {
            let Ok(index) = horizon::index() else {
                return;
            };
            let lines = horizon::turn_off_revoked(&index, &home);
            if !lines.is_empty() {
                let _ = tx.send(Event::TakenDown(lines));
            }
        });
    }

    /// At start: recover interrupted updates, then update every Horizon instance's registry
    /// content when enabled ([`auto_update`]), reading the selected instance's list again after.
    pub(super) fn mods_auto_update(&mut self) {
        let enabled = self.settings.auto_updates_mods();
        let list: Vec<AutoTarget> = self
            .instances
            .list
            .iter()
            .map(|i| AutoTarget {
                instance: i.clone(),
            })
            .collect();
        let tx = self.mods.tx.clone();
        // Begun here, before the thread: a Play pressed at once finds it to stop.
        let batch = horizon::auto::Batch::start();
        std::thread::spawn(move || {
            let lines = auto_update(&list, enabled, &batch, &|_| {});
            if !lines.is_empty() {
                let _ = tx.send(Event::AutoUpdated(lines));
            }
        });
    }

    /// Turns a Horizon mod the browser installed on or off, as the game's Options > Mods does;
    /// in a Java instance, renames its file.
    pub(super) fn mods_switch(&mut self, e: &installed::Entry) {
        let home = self.mods.home();
        // An update holds the folder: the window doesn't wait for it.
        let Some(_lock) = browser::try_lock_home(&home) else {
            self.mods.message = Some(Err(tr("Wait for the current operation to finish.").into()));
            return;
        };
        if self.mods.java.is_some() {
            let on = !java_instance::is_on(&home, e);
            self.mods.message = Some(java_instance::set_on(&home, e, on).map(|()| {
                format!(
                    "{} is {}. The game reads this when it starts.",
                    e.title,
                    if on { "on" } else { "off" }
                )
            }));
            return;
        }
        let Some(id) = horizon::mod_id(e) else {
            return;
        };
        let on = !java::is_enabled(&home, id);
        if on
            && native_status::is_native_file(&e.file)
            && self.settings.native_mods_allowed_at.is_none()
        {
            self.pending_consent = Some(PendingConsent::Toggle(e.clone()));
            return;
        }
        let revoked = horizon::known_index().and_then(|index| {
            let hash = e.checksum.trim_start_matches("SHA-256:");
            index.revoked(&e.project, hash).map(|r| r.reason.clone())
        });
        self.mods.message = Some(match revoked.filter(|_| on) {
            Some(reason) => Err(format!("{} was taken down: {reason}", e.title)),
            None => java::set_enabled(&home, id, on).map(|()| {
                format!(
                    "{} is {}. The game reads this when it starts.",
                    e.title,
                    if on { "on" } else { "off" }
                )
            }),
        });
        self.recheck_held();
    }

    /// Checks the Java mods among `found` that aren't checked yet, a few at a time, on threads:
    /// a cached check answers at once, else the jar is downloaded and read.
    pub(super) fn mods_check(&mut self, found: Vec<Project>) {
        let m = &mut self.mods;
        if m.java.is_some() {
            return;
        }
        let todo: Vec<Project> = found
            .into_iter()
            .filter(|p| p.kind == PackKind::Mod && p.source != SourceId::Horizon)
            .filter(|p| p.support().installable())
            .filter(|p| !m.checks.contains_key(&(p.source, p.id.clone())))
            .collect();
        if todo.is_empty() {
            return;
        }
        for p in &todo {
            m.checks.insert((p.source, p.id.clone()), Checking::Running);
        }
        // A version other than 26.3 asked for: check the newest file for 1.21 and later.
        let everything = m.everything || m.browse.filters.other_version();
        let tx = m.tx.clone();
        let queue = std::sync::Mutex::new(todo.into_iter());
        std::thread::spawn(move || {
            // Checks are kept in the default game folder, shared by every instance.
            let home = backend::game_home();
            std::thread::scope(|s| {
                for _ in 0..CHECKING {
                    s.spawn(|| {
                        while let Some(p) = queue.lock().unwrap_or_else(|e| e.into_inner()).next() {
                            let result = browser::source(p.source)
                                .ok_or_else(|| {
                                    trf("{source} isn't set up.", &[("source", p.source.label())])
                                })
                                .and_then(|source| {
                                    java::check_project(&home, &*source, &p, everything, &|_| {})
                                });
                            // The project's page, if open, shows the verdict beside its version.
                            if let Ok((version, check)) = &result {
                                let key = (p.source, p.id.clone());
                                let _ =
                                    tx.send(Event::Loaded(super::mods_project::Loaded::Checked(
                                        key,
                                        version.id.clone(),
                                        check.verdict,
                                    )));
                            }
                            let result = result.map(|(_, check)| Box::new(check));
                            let _ = tx.send(Event::Checked((p.source, p.id), result));
                        }
                    });
                }
            });
        });
    }

    /// Reloads the installed list in the background: the checked load waits
    /// for the home lock there, not on the draw. The result applies only if
    /// the home and the reload generation are still current.
    fn reload_installed_async(&mut self, cx: &mut Context<Self>) {
        let home = self.mods.home();
        self.mods.reload_pending = false;
        self.mods.reload_gen += 1;
        let gen = self.mods.reload_gen;
        let task = cx.background_executor().spawn(async move {
            let list = installed::Installed::load(&home);
            let chosen = horizon::chosen(&home);
            (home, list, chosen)
        });
        cx.spawn(async move |this, cx| {
            let (home, list, chosen) = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.mods.home() != home || this.mods.reload_gen != gen {
                    return;
                }
                match list {
                    Ok(list) => this.mods.installed = list.entries,
                    Err(e) => {
                        this.mods.installed.clear();
                        this.mods.message = Some(Err(e));
                    }
                }
                this.mods.chosen = chosen;
                cx.notify();
            });
        })
        .detach();
    }

    /// Looks for newer versions of what the browser installed.
    fn mods_check_updates(&mut self) {
        let entries = self.mods.installed.clone();
        self.mods.update_check += 1;
        let check = self.mods.update_check;
        if entries.is_empty() {
            return;
        }
        let tx = self.mods.tx.clone();
        let java = self.mods.java.clone();
        let home = self.mods.home();
        std::thread::spawn(move || {
            // One for all of them: each would read the game's mod calls again.
            let _game = java
                .is_none()
                .then(|| horizon_launcher::game_shader_api::for_home(&home));
            let mut found = HashMap::new();
            for e in entries {
                // A Horizon row whose file is missing offers Remove, not an update. (A Java
                // instance's jar turned off is renamed: its recorded file isn't there.)
                if java.is_none() && installed::file_missing(&home, &e) {
                    continue;
                }
                let Some(source) = browser::source(e.source) else {
                    continue;
                };
                let newer = match &java {
                    Some(target) => java_instance::update_for(&*source, target, &home, &e),
                    None => installed::update_for(&*source, &home, &e),
                };
                if let Ok(Some(v)) = newer {
                    let offer = installed::Offer::new(&e, &v);
                    found.insert(
                        (e.source, e.project),
                        UpdateOffer {
                            installed_version: e.version,
                            offer,
                        },
                    );
                }
            }
            let _ = tx.send(Event::Updates(check, found));
        });
    }

    /// What Update all updates and what its button counts: each installed pack a newer version
    /// was found for, but not a Horizon mod whose file is gone now (its row offers Remove), nor
    /// one that could only go back to an older version (its row offers that).
    pub(super) fn mods_updatable(&self) -> Vec<&installed::Entry> {
        if self.mods.updates.is_empty() {
            return Vec::new();
        }
        let home = self.mods.home();
        let mut todo: Vec<_> = self
            .mods
            .installed
            .iter()
            .filter(|e| goes_forward(&self.mods.updates, e))
            .filter(|e| self.mods.java.is_some() || !installed::file_missing(&home, e))
            .collect();
        todo.dedup_by(|a, b| a.source == b.source && a.project == b.project);
        todo
    }

    /// Updates every installed pack a newer version was found for, one after the other on a
    /// thread, each checked as an install is. One failing doesn't stop the others.
    pub(super) fn mods_update_all(&mut self) {
        self.mods_load();
        let todo = self.mods_updatable().into_iter().cloned().collect();
        self.mods_update_entries(todo);
    }

    fn mods_update_entries(&mut self, todo: Vec<installed::Entry>) {
        if self.mods.busy.is_some() || todo.is_empty() {
            return;
        }
        self.mods.message = None;
        self.mods.busy = Some(("all".into(), tr("Updating…").into(), 0.));
        let tx = self.mods.tx.clone();
        let home = self.mods.home();
        let java = self.mods.java.clone();
        let instance = self
            .selected_instance()
            .map_or_else(|| tr("Horizon").to_owned(), |i| i.name.clone());
        std::thread::spawn(move || {
            let count = todo.len();
            let (mut done, mut failed) = (Vec::new(), Vec::new());
            for (i, entry) in todo.into_iter().enumerate() {
                let step = |line: &str, f: f32| {
                    let overall = (i as f32 + f) / count as f32;
                    let _ = tx.send(Event::Progress(
                        trf(
                            "{current} of {count}: {line}",
                            &[
                                ("current", &(i + 1).to_string()),
                                ("count", &count.to_string()),
                                ("line", line),
                            ],
                        ),
                        overall,
                    ));
                };
                let updated = browser::source(entry.source)
                    .ok_or_else(|| {
                        trf(
                            "{source} isn't set up.",
                            &[("source", entry.source.label())],
                        )
                    })
                    .and_then(|source| {
                        if reviews_resource_pack(entry.kind, entry.source, java.as_ref()) {
                            return installed::update_modrinth_resource_pack(
                                &*source,
                                &entry,
                                &home,
                                &|version, reason| {
                                    let title = trf(
                                        "Update {pack} to {version} in {instance}?",
                                        &[
                                            ("pack", &entry.title),
                                            ("version", &version.number),
                                            ("instance", &instance),
                                        ],
                                    );
                                    confirm_pack(&tx, title, reason, tr("Update"))
                                },
                                &step,
                            );
                        }
                        let p = source.project(&entry.project)?;
                        if p.kind != entry.kind || !can_install_in(p.kind, p.source, java.as_ref())
                        {
                            return Err(tr(
                                "This pack cannot be installed in the selected instance.",
                            )
                            .into());
                        }
                        match &java {
                            Some(target) => {
                                java_instance::install(&*source, target, &p, &home, &step)
                            }
                            None => installed::update(&*source, &p, &home, &step),
                        }
                    });
                match updated {
                    Ok(entries) => {
                        done.extend(
                            entries
                                .into_iter()
                                .filter(|e| e.project == entry.project)
                                .map(|e| format!("{} {}", e.title, e.number)),
                        );
                        let _ = tx.send(Event::UpdateApplied(
                            home.clone(),
                            (entry.source, entry.project),
                        ));
                    }
                    Err(e) => failed.push(trf(
                        "{pack}: {reason}",
                        &[("pack", &entry.title), ("reason", &e)],
                    )),
                }
            }
            let updated = match done.is_empty() {
                true => String::new(),
                false => trf(
                    "Updated {packs}, checksums checked.",
                    &[("packs", &done.join(", "))],
                ),
            };
            let result = match failed.is_empty() {
                true if updated.is_empty() => Ok(tr("Already up to date.").into()),
                true => Ok(updated),
                false => Err(format!(
                    "{updated}\n{}",
                    trf("Not updated: {packs}", &[("packs", &failed.join("\n"))])
                )
                .trim()
                .to_string()),
            };
            let _ = tx.send(Event::Done(result, false, None));
        });
    }

    /// Installs (or updates) a project on a thread: a pack into its folder, a modpack into
    /// Modpacks.
    pub(super) fn mods_install(&mut self, request: InstallRequest) {
        if self.mods.busy.is_some() {
            return;
        }
        self.mods_load();
        let Some(kind) = self.mods.install_kind(&request) else {
            return;
        };
        let (source, id) = request.item();
        if !can_install_in(kind, source, self.mods.java.as_ref()) {
            self.mods.message = Some(Err(tr(
                "This pack cannot be installed in the selected instance.",
            )
            .into()));
            return;
        }
        if matches!(request, InstallRequest::Installed(..))
            && reviews_resource_pack(kind, source, self.mods.java.as_ref())
        {
            if let Some(entry) = self
                .mods
                .installed
                .iter()
                .find(|e| e.source == source && e.project == id)
            {
                self.mods_update_entries(vec![entry.clone()]);
            }
            return;
        }
        let pack = match &request {
            InstallRequest::Browse(p) if self.mods.needs_pack_review(p) => Some(p.as_ref()),
            _ => None,
        };
        let mut reviewed_pack = None;
        if let Some(p) = pack {
            let open = self
                .mods
                .browse
                .open
                .as_ref()
                .filter(|o| o.project.source == p.source && o.project.id == p.id);
            match open.and_then(|o| o.pack_review.as_ref()) {
                Some(Ok(review)) if review.support.installable() => {
                    reviewed_pack = Some(review.clone());
                }
                _ => {
                    if open.is_none() {
                        self.mods_open(p.clone());
                    }
                    return;
                }
            }
        }
        let mut offer = None;
        if source == SourceId::Horizon && kind == PackKind::Mod {
            offer = match &request {
                InstallRequest::Browse(p) | InstallRequest::Companion(p) => {
                    self.mods.about(p).and_then(|a| a.offer.clone())
                }
                InstallRequest::Palette(_) => self.mods.palette_offers.get(id).cloned(),
                InstallRequest::Installed(..) => None,
            };
            if offer.is_none() && !matches!(request, InstallRequest::Installed(..)) {
                self.mods.message = Some(Err(tr(
                    "Horizon couldn't verify this release against the selected build.",
                )
                .into()));
                return;
            }
        }
        // The first native mod: the trust notice, before anything is installed.
        let first_native = source == SourceId::Horizon
            && self.settings.native_mods_allowed_at.is_none()
            && offer
                .as_ref()
                .map_or_else(|| horizon::is_native_mod(id), horizon::fit::Offer::native);
        if first_native {
            self.pending_consent = Some(PendingConsent::Install(request));
            self.content_scroll
                .handle
                .set_offset(gpui::point(px(0.), px(0.)));
            return;
        }
        let id = id.to_owned();
        let known = match request {
            InstallRequest::Browse(p)
            | InstallRequest::Companion(p)
            | InstallRequest::Palette(p) => Some(*p),
            InstallRequest::Installed(..) => None,
        };
        self.mods.message = None;
        self.mods.busy = Some((
            id.clone(),
            trf("Asking {source}…", &[("source", source.label())]),
            0.,
        ));
        // A new install: its fill starts from nothing, not where the last one stopped.
        motion::forget("mods-detail-wait");
        motion::forget(&format!("mods-row-install-{id}"));
        // An older version than the installed one is only installed once the player says so.
        let update = known.is_none();
        let key = (source, id.clone());
        let offered = self.mods.updates.get(&key).filter(|_| update);
        let back = offered.filter(|offer| offer.back).and_then(|offer| {
            let mut entries = self.mods.installed.iter();
            let entry = entries.find(|e| e.source == source && e.project == id)?;
            Some((entry.clone(), offer.number.clone()))
        });
        // Offered until it is installed: the player can still say no.
        if back.is_none() {
            self.mods.updates.remove(&key);
        }
        let everything = self.mods.everything || self.mods.browse.filters.other_version();
        // A modpack is ported for the selected version as soon as it is imported.
        let resources = self
            .selected()
            .filter(|tag| backend::is_prepared(tag))
            .map(|tag| backend::resources(tag));
        let tx = self.mods.tx.clone();
        let home = self.mods.home();
        let java = self.mods.java.clone();
        let instance = self
            .selected_instance()
            .map_or_else(|| "Horizon".to_string(), |i| i.name.clone());
        let world = self.mods.selected_world().cloned();
        std::thread::spawn(move || {
            let last = std::cell::Cell::new(-1);
            let progress = |line: &str, f: f32| {
                let pct = (f * 100.) as i32;
                if last.replace(pct) != pct {
                    let _ = tx.send(Event::Progress(line.to_string(), f));
                }
            };
            let mut modpack = false;
            let mut registry_pack = None;
            let result = browser::source(source)
                .ok_or_else(|| trf("{source} isn't set up.", &[("source", source.label())]))
                .and_then(|source| {
                    let p = match known {
                        Some(p) => p,
                        None => source.project(&id)?,
                    };
                    if p.kind != kind || !can_install_in(p.kind, p.source, java.as_ref()) {
                        return Err(
                            tr("This pack cannot be installed in the selected instance.").into(),
                        );
                    }
                    if let Some(target) = java.as_ref().filter(|t| t.takes(p.kind)) {
                        let done = java_instance::install(&*source, target, &p, &home, &progress)?;
                        let (main, deps) = split_installed_names(&done, &p.id);
                        return Ok(match deps {
                            Some(deps) => trf(
                                "Installed {main} and dependencies ({deps}), checksums checked.",
                                &[("main", &main), ("deps", &deps)],
                            ),
                            None => trf(
                                "Installed {mods}, checksums checked.",
                                &[("mods", &main)],
                            ),
                        });
                    }
                    if p.kind == PackKind::DataPack {
                        let (world, name) = world.ok_or_else(|| {
                            tr("Pick the world the data pack goes into first.").to_string()
                        })?;
                        let done =
                            installed::install_datapack(&*source, &p, everything, &world, &|f| {
                                progress(&p.title, f)
                            })?;
                        return Ok(trf(
                            "Put {pack} {version} in {world}'s data packs, checksum checked: the \
                             game turns it on when the world opens. {coverage}",
                            &[
                                ("pack", &p.title),
                                ("version", &done.number),
                                ("world", &name),
                                ("coverage", &done.coverage.summary()),
                            ],
                        ));
                    }
                    modpack = p.kind == PackKind::Modpack;
                    if modpack && p.source == SourceId::Horizon {
                        let pack = horizon::pack::install(&p.id, &progress)?;
                        registry_pack = Some(pack.work.clone());
                        if let Some(url) = &p.icon {
                            horizon_launcher::instances::adopt_icon(
                                &horizon::pack::home(&pack.work),
                                url,
                            );
                        }
                        let instance = format!("{} {}", pack.name, pack.version);
                        let mut text =
                            trf("Installed in {instance}", &[("instance", &instance)]).to_string();
                        if pack.skipped_configs {
                            text.push(' ');
                            text.push_str(tr(
                                "Kept existing mod configs. Only missing configs are installed.",
                            ));
                        }
                        if !pack.held_off.is_empty() {
                            text.push_str(&format!(
                                " {}",
                                trf(
                                    "Native mods left off until you allow them: {mods}.",
                                    &[("mods", &pack.held_off.join(", "))]
                                )
                            ));
                        }
                        return Ok(text);
                    }
                    if modpack {
                        let folder = modpacks::downloads()?;
                        let file = installed::fetch_modpack(&*source, &p, folder.path(), &|f| {
                            progress(&p.title, f)
                        })?;
                        let log = |line: String| progress(&line, 1.);
                        let pack = modpacks::import_and_port(&file, resources.as_deref(), &log)?;
                        if let Some(url) = &p.icon {
                            horizon_launcher::instances::adopt_icon(
                                &modpacks::profile_home(&pack.work),
                                url,
                            );
                        }
                        return Ok(format!(
                            "{} {}",
                            modpacks::outcome(&pack),
                            tr("Play it from the list above.")
                        ));
                    }
                    let done = match (reviewed_pack, offer) {
                        (Some(review), _) => {
                            if !review.confirm_optional_mods(|version, reason| {
                                let title = trf(
                                    "Install {pack} {version} in {instance}?",
                                    &[
                                        ("pack", &p.title),
                                        ("version", &version.number),
                                        ("instance", &instance),
                                    ],
                                );
                                confirm_pack(&tx, title, reason, tr("Install"))
                            }) {
                                return Err(tr("Installation canceled.").into());
                            }
                            installed::install_reviewed_resource_pack(
                                &*source, review, &home, &progress,
                            )
                        }
                        (None, None) if update && back.is_none() => {
                            installed::update(&*source, &p, &home, &progress)
                        }
                        (None, offer) => {
                            let ask = |old: &installed::Entry, to: &str| {
                                confirm_pack(&tx, go_back_question(old, to), "", tr("Go back"))
                            };
                            let put = |refusal: horizon::Refusal<'_>| match &offer {
                                Some(offer) => {
                                    horizon::fit::install(offer, &home, refusal, &progress)
                                }
                                None => installed::install_forward(
                                    &*source, &p, everything, &home, refusal, &progress,
                                ),
                            };
                            let offered = back.as_ref().map(|(old, to)| (old, to.as_str()));
                            let done = install_asking(offered, &ask, &put)?;
                            if back.is_some() {
                                let _ = tx.send(Event::UpdateApplied(home.clone(), key));
                            }
                            Ok(done)
                        }
                    }?;
                    let (main, deps) = split_installed_names(&done, &p.id);
                    let mods = done
                        .iter()
                        .map(|e| format!("{} {}", e.title, e.number))
                        .collect::<Vec<_>>()
                        .join(", ");
                    if done.iter().any(|e| native_status::is_native_file(&e.file)) {
                        return Ok(match deps {
                            Some(deps) => trf(
                                "Installed {main} and dependencies ({deps}) into {instance}. Build to play with it.",
                                &[("main", &main), ("deps", &deps), ("instance", &instance)],
                            ),
                            None => trf(
                                "Installed {mods} into {instance}. Build to play with it.",
                                &[("mods", &mods), ("instance", &instance)],
                            ),
                        });
                    }
                    if p.source == SourceId::Horizon && p.kind == PackKind::Mod {
                        return Ok(match deps {
                            Some(deps) => trf(
                                "Installed {main} and dependencies ({deps}) into horizon-mods and turned them on, checksum checked (Options > Mods in the game).",
                                &[("main", &main), ("deps", &deps)],
                            ),
                            None => trf(
                                "Installed {mods} into horizon-mods and turned it on, checksum \
                                 checked (Options > Mods in the game).",
                                &[("mods", &mods)],
                            ),
                        });
                    }
                    if p.kind == PackKind::Mod {
                        let skipped = done.last().map_or(0, |e| e.skipped.len());
                        let ported = match deps {
                            Some(deps) => trf(
                                "Ported {main} and dependencies ({deps}) into horizon-mods and turned on (Options > Mods in the game).",
                                &[("main", &main), ("deps", &deps)],
                            ),
                            None => trf(
                                "Ported {mods} into horizon-mods and turned on (Options > Mods in \
                                 the game).",
                                &[("mods", &mods)],
                            ),
                        };
                        return Ok(if skipped > 0 {
                            format!(
                                "{ported} {}",
                                tr("What didn't port is listed under Installed.")
                            )
                        } else {
                            ported
                        });
                    }
                    Ok(pack_install_notice(p.kind, p.source, &mods))
                });
            let _ = tx.send(Event::Done(result, modpack, registry_pack));
        });
    }

    pub(super) fn mods_field(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let m = &self.mods;
        let focused = m.focused;
        let placeholder = if t.glass {
            self.mods_placeholder()
        } else {
            tr("Search, then Enter").into()
        };
        let field = div()
            .id("mods-search")
            .track_focus(&m.focus)
            .child(crate::pad_nav::field(&m.focus))
            .flex()
            .items_center()
            .gap(px(10.))
            .when(!t.glass, |d| d.w(px(320.)))
            .h(px(theme::FIELD + 4.))
            .px(px(12.))
            .cut_straight()
            .bg(if focused {
                t.accent.opacity(0.12)
            } else {
                t.well
            })
            .text_size(px(theme::UI.px))
            .cursor_text()
            .child(if t.glass {
                crate::glass_ui::icon("search-01", 17., crate::glass_ui::white(0.55))
                    .into_any_element()
            } else {
                blocks::icon("search", 18., t.muted).into_any_element()
            })
            .child(line_edit::content_with(
                &m.text,
                &t,
                focused,
                false,
                false,
                placeholder,
            ))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                window.focus(&this.mods.focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let had_text = !this.mods.text.text().trim().is_empty();
                match line_edit::handle(&mut this.mods.text, ev, cx) {
                    Key::Enter => this.mods_search(0),
                    _ if had_text
                        && this.mods.text.text().trim().is_empty()
                        && this.mods.source() == SourceId::Modrinth =>
                    {
                        this.mods_search(0)
                    }
                    Key::Escape => window.blur(cx),
                    Key::Pass => return,
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
            }));
        // The glass look's: `rounded-[12px] h-11 bg-white/[0.07] px-3.5`, a 17 px search icon.
        let field = if t.glass {
            use horizon_theme::glass::{fill, radius};
            field
                .h(px(44.))
                .px(px(14.))
                .rounded(px(radius::ROW))
                .bg(crate::glass_ui::white(if focused {
                    fill::FIELD_FOCUS
                } else {
                    fill::FIELD
                }))
                .font_family(horizon_theme::glass::FONT)
                .text_size(px(14.))
        } else {
            field
        };
        line_edit::mouse(field, cx, |this| &mut this.mods.text)
    }

    /// Reads what the browser installed in the selected instance (once per instance) and looks
    /// for updates: the Mods page and Home's Mods tab (`instance_mods.rs`) show it. Packs and mods
    /// go into the selected instance: picking another reads its list.
    pub(super) fn mods_load(&mut self) {
        let instance = self.selected_instance();
        let id = instance.map(|i| i.id.clone());
        let home = instance.map(|i| i.home.clone());
        let java = instance.and_then(|i| i.java.as_ref()).map(|j| j.target());
        let target_changed = self.mods.set_target(id, home, java);
        // The instance moved to another Horizon (picked, or an update it follows): the versions
        // that fit change, so look for updates again.
        let plays = self.selected().cloned();
        let build_changed = self.mods.set_build(plays);
        if target_changed || (self.mods.java.is_none() && build_changed) {
            if let Some(palette) = &mut self.palette {
                palette.reset_mods();
            }
            self.mods.palette_offers.clear();
        }
        if self.mods.loaded && !target_changed && self.mods.java.is_none() && build_changed {
            self.mods.updates.clear();
            self.mods_check_updates();
        }
        if !self.mods.loaded || target_changed {
            // Never wait on the draw's thread: hold a try-lock through the
            // (re-entrant) reload, or let the next tick reload in the
            // background if an install holds the lock.
            if let Some(_lock) = browser::try_lock_home(&self.mods.home()) {
                self.mods.reload_installed();
            } else {
                self.mods.reload_pending = true;
            }
            self.mods.installed_list.reset();
            self.mods.updates.clear();
            self.mods.confirm_remove = None;
            self.mods.read_worlds();
            self.mods_check_updates();
            self.mods_taken_down();
            self.mods.loaded = true;
        }
    }

    /// Opens a project's page from Home's installed list; Back returns to Home's Installed mods tab.
    pub(super) fn mods_open_from_home(&mut self, project: Project) {
        self.mods_load();
        self.mods_open_page(project, false);
        self.go(Page::Mods);
        self.mods_back_home = true;
    }

    /// Reopens a project after an error without losing the page from which it was reached.
    pub(super) fn mods_reopen(&mut self, project: Project) {
        let back_home = self.mods_back_home;
        // One the installed list opened, whose source never answered, is looked up again.
        let looked_up = self.mods.browse.looked_up();
        self.mods_open_page(project, looked_up);
        self.mods_back_home = back_home;
    }

    /// Whether Back from the open project page should return to Home.
    pub(super) fn mods_back_to_home(&self) -> bool {
        self.mods_back_home
    }

    /// Closes the project page and returns to the page that opened it.
    pub(super) fn mods_close_project(&mut self) {
        self.mods.browse.open = None;
        if self.mods_back_home {
            self.mods_back_home = false;
            self.home_tab = home_tabs::HomeTab::Mods;
            self.go(Page::Play);
        }
    }

    /// Opens a kind's tab: its first source, its own filters, a new search.
    pub(super) fn mods_set_kind(&mut self, kind: PackKind) {
        if self.mods.set_kind(kind) {
            self.mods_search(0);
        }
    }

    /// The source control is shared by the Glass and Blocks layouts.
    pub(super) fn mods_source_switch(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        switches(self.mods.kind, self.mods.java.is_some()).then(|| {
            let this = cx.entity().downgrade();
            segments(
                "mods-sources",
                &SOURCES,
                self.mods.source(),
                &self.theme,
                move |source, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if this.mods.source != source {
                            this.mods.source = source;
                            this.mods.reset_browse_context();
                            this.mods_search(0);
                            cx.notify();
                        }
                    });
                },
            )
        })
    }

    fn mods_compatibility_toggle(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let build = self.mods.can_filter_build();
        let (active, caption) = if build {
            (self.mods.browse.filters.works_on, tr("Works with my build"))
        } else {
            (self.mods.everything, tr("Show everything"))
        };
        let label = if t.glass {
            crate::glass_ui::text(13., FontWeight::NORMAL, 0.7)
        } else {
            text(theme::LABEL).text_color(t.ink_soft)
        };
        keyboard(div().id("mods-everything"), &t)
            .flex()
            .items_center()
            .gap(px(if t.glass { 10. } else { 8. }))
            .cursor_pointer()
            .child(widgets::switch_face("mods-everything-switch", active, &t))
            .child(label.child(caption))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if build {
                    let filters = &mut this.mods.browse.filters;
                    filters.works_on = !filters.works_on;
                    this.mods.shown = None;
                } else {
                    this.mods.toggle_everything();
                }
                this.mods_search(0);
                cx.notify();
            }))
    }

    /// Remove, then Remove for good: an installed project leaves the instance on the second
    /// click.
    pub(super) fn mods_remove_click(&mut self, id: String) {
        if self.mods.confirm_remove.as_ref() == Some(&id) {
            let _ = self.mods_remove(&id);
        } else {
            self.mods.confirm_remove = Some(id);
        }
    }

    /// The project `id` leaves the selected instance now; what happened, for the page's notice.
    pub(super) fn mods_remove(&mut self, id: &str) -> Result<String, String> {
        let home = self.mods.home();
        let Some(_lock) = browser::try_lock_home(&home) else {
            let busy: Result<String, String> =
                Err(tr("Wait for the current operation to finish.").into());
            self.mods.message = Some(busy.clone());
            return busy;
        };
        let removed = match self.mods.java {
            Some(_) => java_instance::remove(&home, id),
            None => installed::remove(&home, id),
        }
        .map(|e| trf("Removed {name}.", &[("name", &e.title)]));
        if let Ok(said) = &removed {
            crate::glass_toast::say(said.clone());
            self.instance_mods_changed();
        }
        self.mods.message = Some(removed.clone());
        self.mods.reload_installed();
        self.mods.installed_list.reset();
        self.mods.confirm_remove = None;
        removed
    }

    /// The palette's search (`glass_palette`): up to four of Horizon's registry mods for `text`,
    /// answered as [`Event::Palette`]. None for a Java instance, which takes Modrinth's files.
    pub(super) fn palette_mods(&mut self, text: String, search: Weak<()>) {
        if self.mods.java.is_some() {
            return;
        }
        let instance = self.selected_instance().cloned();
        let tx = self.mods.tx.clone();
        let installed = self
            .mods
            .installed
            .iter()
            .filter(|e| e.source == SourceId::Horizon && e.kind == PackKind::Mod)
            .map(|e| e.project.clone())
            .collect();
        std::thread::spawn(move || {
            if search.strong_count() == 0 {
                return;
            }
            let _game = instance
                .as_ref()
                .map(|i| horizon_launcher::game_shader_api::for_home(&i.home));
            let (found, offers) = horizon::fit::Browser::new(instance.as_ref())
                .map(|b| b.palette(&text, &installed))
                .unwrap_or_default();
            let _ = tx.send(Event::Palette(search, found, offers));
        });
    }

    /// Whether the selected instance has `p` (the palette's Install or Remove).
    pub(super) fn mods_has(&self, p: &Project) -> bool {
        self.mods.entry(p).is_some()
    }

    pub(super) fn mods_page(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        self.mods_load();
        if !self.mods.asked {
            self.mods_search(0);
        }
        if t.glass {
            return self.glass_mods_page(cx);
        }
        let header = page_header(
            "Mods",
            tr("Browse the Horizon Registry and find resource, shader and data packs on Modrinth."),
            &t,
        );
        let this = cx.entity().downgrade();
        let open = self.mods.kind;
        let kinds = blocks::tabs("mods-kind", &KINDS, open, &t, {
            let this = this.clone();
            move |kind, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.mods_set_kind(kind);
                    cx.notify();
                });
            }
        });
        // The registry lists only what was made for Horizon: no "everything", and of the filters
        // only its categories.
        let registry = self.mods.source() == SourceId::Horizon;
        let filters = self.mods_filters(cx);
        // The registry's sort sits below the GitHub row, above the list it orders.
        let registry_sort = registry.then(|| self.mods_sort_bar(cx));
        let controls = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .child(self.mods_field(cx))
                    .when(
                        self.mods.can_show_everything() || self.mods.can_filter_build(),
                        |d| d.child(self.mods_compatibility_toggle(cx)),
                    ),
            )
            .children(
                self.mods_source_switch(cx)
                    .map(|switch| div().flex().child(switch)),
            )
            .child(filters)
            .children(self.mods_target_line(cx));
        // The kinds are inventory tabs on the panel that holds the open one.
        let body = blocks::panel(&t).flex().flex_col().gap(px(24.)).p(px(20.));
        let page = |body: Div| {
            div()
                .flex()
                .flex_col()
                .gap(px(32.))
                .child(header)
                .child(div().flex().flex_col().child(kinds).child(body))
        };
        if let Some(project) = self.mods_project_page(cx) {
            return page(body.children(self.mods_busy_plate()).child(project));
        }
        let mut body = body.children(self.mods_busy_plate());
        if self.mods.kind == PackKind::Modpack {
            body = body
                .child(self.imported_packs(cx))
                .child(div().h(px(2.)).bg(t.rule))
                .child(section_title("Browse modpacks", "search", &t));
        }
        body = body.child(controls);
        // Native mods from a GitHub link: Horizon instances, on the Mods tab.
        if self.mods.kind == PackKind::Mod && self.mods.java.is_none() {
            body = body.child(self.github_panel(cx));
        }
        body = body.children(registry_sort);
        if let Some(list) = self.mods_installed_list(cx) {
            body = body.child(list);
        }
        page(body.child(self.mods_results(cx)))
    }

    /// Which instance installs go into, even when it is the only one: native mods build into it.
    /// A modpack becomes an instance of its own.
    fn mods_target_line(&self, cx: &mut Context<Self>) -> Option<Div> {
        let instance = self.selected_instance()?;
        if self.mods.kind == PackKind::DataPack {
            return Some(self.mods_world_picker(&instance.name, cx));
        }
        // The glass page's heading already says where installs go.
        if self.mods.kind == PackKind::Modpack || self.theme.glass {
            return None;
        }
        let name = [("instance", instance.name.as_str())];
        Some(text(theme::CAPTION).text_color(self.theme.muted).child(
            if self.instances.list.len() < 2 {
                trf("Installs into {instance}.", &name)
            } else {
                trf(
                    "Installs into {instance}: pick another instance on the left.",
                    &name,
                )
            },
        ))
    }

    /// The world data packs go into: one of the instance's, picked here.
    fn mods_world_picker(&self, instance: &str, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let caption = |s: String| text(theme::CAPTION).text_color(t.muted).child(s);
        let Some((path, name)) = self.mods.selected_world() else {
            return div().child(caption(trf(
                "A data pack goes into a world, and {instance} has none yet: create one in the game, then come back.",
                &[("instance", instance)],
            )));
        };
        let open = self.mods.world_picker_open;
        let folder = world_picker_folder(path);
        let rounding = if t.glass {
            horizon_theme::glass::radius::ROW
        } else {
            theme::RADIUS
        };
        let trigger = keyboard(div().id("mods-world-picker"), &t)
            .flex()
            .items_center()
            .gap(px(12.))
            .h(px(48.))
            .px(px(12.))
            .rounded(px(rounding))
            .bg(t.plate_soft)
            .hover(move |s| s.bg(t.plate))
            .cursor_pointer()
            .child(world_picker_text(name, &folder, &t))
            .tooltip(crate::glass_ui::tip(folder))
            .child(
                blocks::icon("chevron-down", 16., t.muted).with_transformation(
                    gpui::Transformation::rotate(gpui::radians(if open {
                        std::f32::consts::PI
                    } else {
                        0.
                    })),
                ),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.mods.world_picker_open = !this.mods.world_picker_open;
                cx.notify();
            }));
        let mut picker = div()
            .id("mods-world-picker-wrap")
            .flex()
            .flex_col()
            .gap(px(6.))
            .w_full()
            .max_w(px(360.))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && this.mods.world_picker_open {
                    this.mods.world_picker_open = false;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(caption(tr("Install data packs into this world").into()))
            .child(trigger);
        if open {
            let mut choices = div()
                .id("mods-world-choices")
                .flex()
                .flex_col()
                .max_h(px(242.))
                .overflow_y_scroll()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .p(px(4.))
                .rounded(px(rounding))
                .bg(t.plate_soft);
            for (i, (path, name)) in self.mods.worlds.iter().enumerate() {
                let selected = self.mods.world.as_ref() == Some(path);
                let folder = world_picker_folder(path);
                let row = keyboard(div().id(("mods-world", i)), &t)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(12.))
                    .h(px(46.))
                    .px(px(8.))
                    .rounded(px(rounding))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(t.plate))
                    .hover(move |s| s.bg(t.plate))
                    .child(world_picker_text(name, &folder, &t))
                    .tooltip(crate::glass_ui::tip(folder))
                    .when(selected, |d| d.child(blocks::icon("check", 16., t.accent)));
                let path = path.clone();
                choices = choices.child(row.on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.mods.world = Some(path.clone());
                        this.mods.world_picker_open = false;
                        cx.notify();
                    },
                )));
            }
            picker = picker.child(crate::pad_nav::viewport_scope(choices));
        }
        div().child(picker)
    }

    /// The install under way and the last install's answer.
    /// The one-time notice before the first native mod is installed: native mods aren't
    /// sandboxed, and what the build takes. Its button installs the mod.
    pub(super) fn mods_busy_plate(&self) -> Vec<Div> {
        let t = self.theme;
        let mut out = Vec::new();
        if let Some((what, line, f)) = &self.mods.busy {
            let caption = if what == "all" {
                tr("Updating")
            } else {
                tr("Installing")
            };
            out.push(
                plate(&t)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(16.))
                    .child(caps(caption).text_color(t.accent))
                    .child(
                        text(theme::CAPTION)
                            .font_family(theme::MONO)
                            .text_color(t.ink_soft)
                            .truncate()
                            .child(format!("{line}  {:.0}%", f * 100.)),
                    ),
            );
        }
        // A short done line is said as a toast ([`Self::mods_message_tick`]), over the page: it
        // moves nothing here. A report, a long result and a failure stay on the page until
        // something replaces them.
        match &self.mods.message {
            Some(Ok(done)) => out.push(
                plate(&t)
                    .p(px(16.))
                    .text_size(px(theme::UI.px))
                    .text_color(t.ink)
                    .child(done.clone()),
            ),
            Some(Err(e)) => out.push(notice(e.clone(), &t)),
            None => {}
        }
        out
    }

    /// From the drain: a short done line goes to the toast, which eases in and out over the
    /// page instead of pushing the list down. A report or a result the toast would cut short
    /// stays on the page ([`toasts`]).
    pub(super) fn mods_message_tick(&mut self) -> bool {
        let m = &self.mods;
        if !matches!(&m.message, Some(Ok(done)) if toasts(done) && m.report.as_ref() != Some(done))
        {
            return false;
        }
        if let Some(Ok(done)) = self.mods.message.take() {
            crate::glass_toast::say(done);
        }
        true
    }

    /// Re-read local/GitHub files when the folder changes, not on every frame.
    fn native_files(&self) -> Vec<native_status::Installed> {
        let home = self.mods.home();
        let key = native_status::fingerprint(&home, None);
        let mut memo = self.mods.native_files.borrow_mut();
        if memo.as_ref().is_none_or(|(k, _)| *k != key) {
            *memo = Some((key, native_status::untracked(&home)));
            self.mods.installed_list.reset();
        }
        memo.as_ref().unwrap().1.clone()
    }

    /// Whether a tracked file in `entries` asks for a native build
    /// ([`native_status::tracked_asks_for_build`]), kept until the native folder changes.
    fn tracked_asks_for_build(&self, entries: &[&installed::Entry]) -> bool {
        let home = self.mods.home();
        let key = format!(
            "{}{}",
            native_status::fingerprint(&home, None),
            entries
                .iter()
                .map(|e| e.file.as_str())
                .collect::<Vec<_>>()
                .join(
                    "
"
                )
        );
        let mut memo = self.mods.tracked_native.borrow_mut();
        if memo.as_ref().is_none_or(|(k, _)| *k != key) {
            let asks = entries
                .iter()
                .any(|e| native_status::tracked_asks_for_build(&home, &e.file));
            *memo = Some((key, asks));
        }
        memo.as_ref().unwrap().1
    }

    fn mods_installed_list(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let kind = self.mods.kind;
        // Each project's own icon (Modrinth's, asked for once), at the row's size.
        let ids = self
            .mods
            .installed
            .iter()
            .filter(|e| e.kind == kind && e.source == SourceId::Modrinth)
            .map(|e| e.project.clone())
            .collect();
        self.ask_project_icons(ids, cx);
        let icon_urls: Vec<Option<String>> = self
            .mods
            .installed
            .iter()
            .filter(|e| e.kind == kind)
            .map(|e| {
                (e.source == SourceId::Modrinth)
                    .then(|| self.project_icons.url(&e.project).map(str::to_owned))
                    .flatten()
            })
            .collect();
        let icons: Vec<Option<PathBuf>> = icon_urls
            .into_iter()
            .map(|url| url.and_then(|url| self.mods_image(&url, browser::images::ROW)))
            .collect();
        let all_dep_statuses = self.mods.dep_statuses();
        let entries_with_deps: Vec<(&installed::Entry, installed::DependencyStatus)> = self
            .mods
            .installed
            .iter()
            .zip(all_dep_statuses)
            .filter(|(e, _)| e.kind == kind)
            .collect();
        let entries: Vec<&installed::Entry> = entries_with_deps.iter().map(|(e, _)| *e).collect();
        let dep_statuses: Vec<installed::DependencyStatus> =
            entries_with_deps.into_iter().map(|(_, s)| s).collect();
        let native_entries = if kind == PackKind::Mod && self.mods.java.is_none() {
            self.native_files()
        } else {
            Vec::new()
        };
        if entries.is_empty() && native_entries.is_empty() {
            return None;
        }
        let mods_list = (kind == PackKind::Mod && self.mods.java.is_none())
            .then(|| java::mods_list(&self.mods.home()));
        let busy = self.mods.busy.is_some();
        let native = native_status::asks_for_build(&native_entries)
            || self.mods.java.is_none() && self.tracked_asks_for_build(&entries);
        let left_out = if native {
            self.native_left_out()
        } else {
            Vec::new()
        };
        let instance = self.selected_instance().map(|i| i.name.clone());
        let row = |i: usize| {
            if i >= entries.len() {
                return self.native_mod_row(
                    &native_entries[i - entries.len()],
                    mods_list.as_deref(),
                    busy,
                    cx,
                );
            }
            let e = entries[i];
            let dep_status = &dep_statuses[i];
            let key = (e.source, e.project.clone());
            let is_native = self.mods.java.is_none() && native_status::is_native_file(&e.file);
            // Many buttons take a second line rather than the mod's name.
            let mut right = div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap(px(8.))
                .max_w(gpui::relative(0.6));
            if let Some(offer) = self.mods.updates.get(&key) {
                let mut update = button(
                    SharedString::from(format!("mods-update-{}", e.project)),
                    offer.label(),
                    Kind::Secondary,
                    &t,
                );
                if busy {
                    update = disabled(update);
                } else {
                    let (source, id) = key.clone();
                    update = update.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mods_install(InstallRequest::Installed(source, id.clone()));
                        cx.notify();
                    }));
                }
                right = right.child(update);
            }
            if let Some(kept) = self
                .mods
                .chosen
                .get(&e.project)
                .filter(|_| e.source == SourceId::Horizon)
            {
                let mut recommended = button(
                    SharedString::from(format!("mods-recommended-{}", e.project)),
                    trf("Use recommended (kept at {version})", &[("version", kept)]),
                    Kind::Ghost,
                    &t,
                );
                if busy {
                    recommended = disabled(recommended);
                } else {
                    let id = e.project.clone();
                    recommended =
                        recommended.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.mods_install(InstallRequest::Installed(
                                SourceId::Horizon,
                                id.clone(),
                            ));
                            cx.notify();
                        }));
                }
                right = right.child(recommended);
            }
            let confirming = self.mods.confirm_remove.as_deref() == Some(e.project.as_str());
            let id = e.project.clone();
            let remove = button(
                SharedString::from(format!("mods-remove-{}", e.project)),
                if confirming {
                    "Remove for good"
                } else {
                    "Remove"
                },
                if confirming {
                    Kind::Secondary
                } else {
                    Kind::Ghost
                },
                &t,
            )
            .when(confirming, |b| b.text_color(t.danger))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mods_remove_click(id.clone());
                cx.notify();
            }));
            let on = match &self.mods.java {
                _ if e.kind != PackKind::Mod => None,
                Some(_) => Some(java_instance::is_on(&self.mods.home(), e)),
                None if e.source == SourceId::Horizon => Some(horizon::mod_id(e).is_some_and(
                    |id| match mods_list.as_deref() {
                        Some(list) => java::is_enabled_in(list, id),
                        None => java::is_enabled(&self.mods.home(), id),
                    },
                )),
                None => None,
            };
            if let Some(on) = on {
                let entry = e.clone();
                right = right.child(
                    div()
                        .id(SharedString::from(format!("mods-switch-{}", e.project)))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        // Each row's switch needs its own id: a knob's slide is tracked by id
                        // alone, so one shared name would slide every row's knob for another
                        // row's change, leaving on knobs on the left and the off knob on the
                        // right (#21308).
                        .child(switch(format!("mods-switch-knob-{}", e.project), on, &t))
                        .child(text(theme::LABEL).text_color(t.ink_soft).child(if on {
                            tr("On")
                        } else {
                            tr("Off")
                        }))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.mods_switch(&entry);
                            cx.notify();
                        })),
                );
            }
            if is_native {
                right = right.child(blocks::badge(tr("NATIVE"), t.muted, &t));
            }
            if is_native && self.settings.native_mods_allowed_at.is_none() {
                let entry = e.clone();
                right = right
                    .child(blocks::badge(tr("Needs permission"), t.muted, &t))
                    .child(
                        button(
                            SharedString::from(format!("native-permission-{}", e.project)),
                            "Allow native mods",
                            Kind::Secondary,
                            &t,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.pending_consent = Some(PendingConsent::Toggle(entry.clone()));
                                cx.notify();
                            },
                        )),
                    );
            }
            if is_native {
                let folder = self.mods.home().join(native_mods::INSTALLED);
                right = right.child(
                    button(
                        SharedString::from(format!("mods-folder-{}", e.project)),
                        "Open folder",
                        Kind::Ghost,
                        &t,
                    )
                    .on_click(move |_, _, cx| {
                        let _ = std::fs::create_dir_all(&folder);
                        crate::glass_toast::open(cx, &folder);
                    }),
                );
            }
            if !dep_status.missing_deps.is_empty() {
                right = right.child(blocks::badge(tr("Missing dependency"), t.warn, &t));
            }
            right = right.child(remove);
            let detail = div()
                .flex()
                .flex_col()
                .child({
                    let from = e
                        .source
                        .shown_for(&e.project)
                        .map(|s| trf("from {source}", &[("source", s)]));
                    let needed = if !dep_status.required_by.is_empty() {
                        Some(trf(
                            "Needed by {mods}",
                            &[("mods", &dep_status.required_by.join(", "))],
                        ))
                    } else {
                        e.dependency
                            .then(|| tr("needed by another pack").to_string())
                    };
                    let part = (e.source == SourceId::Horizon)
                        .then(|| horizon::primary_title(&e.project))
                        .flatten()
                        .map(|title| trf("part of {title}", &[("title", &title)]));
                    let with = (e.source == SourceId::Horizon)
                        .then(|| {
                            let n = horizon::installed_companion_count(
                                &e.project,
                                &self.mods.installed,
                            );
                            (n > 0).then(|| {
                                trf(
                                    "with {count} companion packages installed",
                                    &[("count", &n.to_string())],
                                )
                            })
                        })
                        .flatten();
                    let origin: Vec<String> = from
                        .into_iter()
                        .chain(needed)
                        .chain(part)
                        .chain(with)
                        .collect();
                    e.verdict
                        .iter()
                        .map(|v| tr(v).to_string())
                        .chain([e.number.clone()])
                        .chain((!origin.is_empty()).then(|| origin.join(", ")))
                        .chain([e.file.clone()])
                        .collect::<Vec<_>>()
                        .join(" · ")
                })
                .children((!dep_status.missing_deps.is_empty()).then(|| {
                    div().text_color(t.warn).child(trf(
                        "Missing required dependencies: {deps}",
                        &[("deps", &dep_status.missing_deps.join(", "))],
                    ))
                }))
                .children((confirming && !dep_status.required_by.is_empty()).then(|| {
                    div().text_color(t.danger).child(trf(
                        "Required by {mods}. Click Remove for good to remove anyway.",
                        &[("mods", &dep_status.required_by.join(", "))],
                    ))
                }))
                .children(instance.as_ref().filter(|_| is_native).map(|name| {
                    div()
                        .text_color(t.ink)
                        .child(trf("Installed in {instance}", &[("instance", name)]))
                }))
                .children(e.skipped.iter().map(|s| {
                    div()
                        .text_color(t.ink_soft)
                        .child(trf("Not ported: {item}", &[("item", s)]))
                }))
                .child(div().font_family(theme::MONO).child(trf(
                    "checked: {checksum}",
                    &[("checksum", &short_sum(&e.checksum))],
                )));
            slot_row(
                Some(blocks::slot(
                    icons[i].clone().map(gpui::ImageSource::from),
                    &e.title,
                    40.,
                    slot_radius(),
                    &t,
                )),
                e.title.clone(),
                Some(detail.into_any_element()),
                Some(right.into_any_element()),
                &t,
            )
        };
        // Every kind's updates at once, whichever tab is open.
        let updatable = self.mods_updatable().len();
        let update_all = (updatable > 0).then(|| {
            let b = button(
                "mods-update-all",
                trf("Update all ({count})", &[("count", &updatable.to_string())]),
                Kind::Secondary,
                &t,
            );
            if busy {
                disabled(b)
            } else {
                b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.mods_update_all();
                    cx.notify();
                }))
            }
        });
        let list = installed_cull::column(
            &self.mods.installed_list,
            &self.content_scroll.handle,
            &entries,
            &native_entries,
            self.mods.confirm_remove.as_deref(),
            self.github.confirm_remove.as_deref(),
            row,
        );
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(caps(tr("Installed")).text_color(t.muted))
                        .children(update_all),
                )
                .children(native.then(|| self.native_build(cx)).flatten())
                .children(
                    left_out
                        .iter()
                        .map(|left| div().text_color(t.warn).child(left.label())),
                )
                .child(list),
        )
    }

    fn mods_retry_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        button("mods-retry", "Try again", Kind::Secondary, &self.theme).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.retry_mods_page();
                cx.notify();
            },
        ))
    }

    fn mods_results(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let m = &self.mods;
        if let Some(e) = &m.error {
            return div()
                .child(notice(e.clone(), &t))
                .child(self.mods_retry_button(cx));
        }
        let shown = m.shown();
        if shown.is_empty() {
            let line: std::borrow::Cow<'_, str> = if m.kind == PackKind::Shader && m.java.is_some()
            {
                tr("Shader packs for Java instances aren't supported yet.").into()
            } else if m.searching || !m.searched {
                tr("Searching…").into()
            } else if !m.results.is_empty() {
                tr("Nothing found that runs in Horizon. Show everything lists the rest.").into()
            } else if m.named() {
                tr("Nothing found.").into()
            } else if let Some(target) = m.java_for(m.kind) {
                trf(
                    "Nothing found for {target}.",
                    &[("target", &target.describe(m.kind))],
                )
                .into()
            } else if m.source() == SourceId::Horizon {
                tr("Nothing in Horizon's registry matches yet.").into()
            } else if m.everything || !m.can_show_everything() {
                tr("Nothing found.").into()
            } else {
                tr("Nothing found that runs in Horizon. Show everything lists the rest.").into()
            };
            let out = div().flex().flex_col().child(centered(&line, &t));
            return self.mods_pagination(out, cx);
        }
        let result_count = shown.len();
        let rows = m.results_list.clone();
        let scroll = self.content_scroll.handle.clone();
        let row = |i: usize| {
            let project = self.mods.results[shown[i]].clone();
            let icon = self.mods_icon(&project, 56., 0.);
            let p = &project;
            let m = &self.mods;
            let busy = m.busy.as_ref().map(|b| b.0.as_str());
            let support = m.support(p);
            let checking = m.checking(p);
            let color = match support {
                Support::Works => t.success,
                Support::Partial(_) => t.warn,
                Support::No(_) => t.muted,
            };
            let mut right = div().flex().items_center().gap(px(8.)).child(blocks::badge(
                m.fit_label(p).unwrap_or_else(|| support.label()),
                color,
                &t,
            ));
            let page_url = p.page.clone();
            if !page_url.is_empty() {
                right = right.child(
                    button(
                        SharedString::from(format!("mods-page-{}", p.id)),
                        "Page",
                        Kind::Ghost,
                        &t,
                    )
                    .on_click(move |_, _, cx| cx.open_url(&page_url)),
                );
            }
            if busy == Some(p.id.as_str()) {
                right = right.child(caps(tr("Installing")).text_color(t.accent));
            } else if m.entry(p).is_some() {
                right = right.child(caps(tr("Installed")).text_color(t.muted));
            } else if checking {
                right = right.child(caps(tr("Checking")).text_color(t.muted));
            } else if support.installable() {
                let label = if p.kind == PackKind::Modpack {
                    "Import"
                } else {
                    "Install"
                };
                let mut install = button(
                    SharedString::from(format!("mods-install-{}", p.id)),
                    label,
                    Kind::Secondary,
                    &t,
                );
                if busy.is_some() {
                    install = disabled(install);
                } else {
                    let p = p.clone();
                    install = install.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mods_install(InstallRequest::Browse(Box::new(p.clone())));
                        cx.notify();
                    }));
                }
                right = right.child(install);
            }
            let mut by = Vec::new();
            by.extend(p.built_for());
            if !p.author.is_empty() {
                by.push(trf("by {author}", &[("author", &p.author)]));
            }
            by.push(trf("{count} downloads", &[("count", &count(p.downloads))]));
            if p.source == SourceId::Horizon {
                let n = horizon::companion_count(&p.id);
                if n > 0 {
                    by.push(trf(
                        "{count} companion packages",
                        &[("count", &n.to_string())],
                    ));
                }
            }
            if let Some(source) = p.source.shown_for(&p.id) {
                by.push(trf("from {source}", &[("source", source)]));
            }
            if !p.license.is_empty() {
                by.push(p.license.clone());
            }
            let detail = div()
                .flex()
                .flex_col()
                .child(div().truncate().child(p.summary.clone()))
                .child(by.join(" · "))
                .children(
                    (p.source == SourceId::Horizon)
                        .then(|| stars(&p.id, &t))
                        .flatten(),
                )
                .children(
                    support
                        .reason()
                        .map(|r| div().text_color(t.ink_soft).child(r.to_string())),
                )
                .children(
                    m.about(p)
                        .map(|about| div().text_color(t.ink_soft).child(about.lines.join(" · "))),
                );
            let open = p.clone();
            let name = div()
                .id(SharedString::from(format!("mods-open-{}", p.id)))
                .flex()
                .items_center()
                .gap(px(12.))
                .cursor_pointer()
                .child(icon)
                .child(div().hover(|s| s.underline()).child(p.title.clone()))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_open(open.clone());
                    cx.notify();
                }));
            index_row(
                m.page * PAGE + i + 1,
                name,
                Some(detail.into_any_element()),
                Some(right.into_any_element()),
                &t,
            )
        };
        let list = rows.column(&scroll, result_count, 8., |_| false, row);
        self.mods_pagination(div().flex().flex_col().child(list), cx)
    }

    /// Pagination controls under `out` when results span multiple pages.
    fn mods_pagination(&self, mut out: Div, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let Some(p) = self.mods.pagination() else {
            return out;
        };
        let searching = self.mods.searching;
        let current = p.page;

        let mut prev = button("mods-page-prev", tr("Previous"), Kind::Ghost, &t);
        if p.can_prev {
            prev = prev.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mods_go_page(current.saturating_sub(1));
                cx.notify();
            }));
        } else {
            prev = disabled(prev);
        }

        let mut controls = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(prev);

        for item in p.items {
            match item {
                PageItem::Ellipsis => {
                    controls = controls
                        .child(text(theme::LABEL).text_color(t.muted).px(px(4.)).child("…"));
                }
                PageItem::Page(target) => {
                    let label = (target + 1).to_string();
                    let id = SharedString::from(format!("mods-page-{target}"));
                    if target == current {
                        controls =
                            controls.child(button(id, label, Kind::Secondary, &t).cursor_default());
                    } else {
                        let mut btn = button(id, label, Kind::Ghost, &t);
                        if searching {
                            btn = disabled(btn);
                        } else {
                            btn = btn.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.mods_go_page(target);
                                cx.notify();
                            }));
                        }
                        controls = controls.child(btn);
                    }
                }
            }
        }

        let mut next = button("mods-page-next", tr("Next"), Kind::Ghost, &t);
        if p.can_next {
            next = next.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mods_go_page(current + 1);
                cx.notify();
            }));
        } else {
            next = disabled(next);
        }
        controls = controls.child(next);

        let indicator = text(theme::CAPTION)
            .font_family(theme::MONO)
            .text_color(t.muted)
            .child(p.indicator);

        out = out.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .pt(px(16.))
                .child(controls)
                .child(indicator),
        );
        out
    }
}

/// Splits installed entries into the requested project (`main_id`) and any auto-installed
/// dependencies so the install notice can name both clearly.
fn split_installed_names(done: &[installed::Entry], main_id: &str) -> (String, Option<String>) {
    let mut main = Vec::new();
    let mut deps = Vec::new();
    for e in done {
        let label = format!("{} {}", e.title, e.number);
        if e.project == main_id {
            main.push(label);
        } else {
            deps.push(label);
        }
    }
    if main.is_empty() {
        let all = done
            .iter()
            .map(|e| format!("{} {}", e.title, e.number))
            .collect::<Vec<_>>()
            .join(", ");
        return (all, None);
    }
    let deps = (!deps.is_empty()).then(|| deps.join(", "));
    (main.join(", "), deps)
}

fn pack_install_notice(kind: PackKind, source: SourceId, mods: &str) -> String {
    if kind == PackKind::Shader && source == SourceId::Modrinth {
        trf(
            "Installed {mods}, checksums checked. Turn it on in the game under Options > Video Settings > Shaders > Shader Packs.",
            &[("mods", mods)],
        )
    } else {
        trf(
            "Installed {mods}, checksums checked. Turn it on in the game: Options > Resource Packs.",
            &[("mods", mods)],
        )
    }
}

/// An instance whose registry projects may update.
pub(super) struct AutoTarget {
    pub(super) instance: instances::Instance,
}

/// The context of `instance`'s automatic updates: Horizon's own instances only, never a modpack's
/// profile, whose pack pins its mods.
fn auto_context(instance: &instances::Instance) -> Option<horizon::auto::Context> {
    let pack = instance.id.starts_with("pack:") || instance.id.starts_with("port:");
    let (false, None) = (pack, &instance.java) else {
        return None;
    };
    Some(horizon::auto::Context {
        in_pack: horizon::auto::in_pack(&instance.home),
    })
}

/// Updates the registry projects of `targets` ([`auto_context`]) as `batch`, which a Play stops.
/// Returns what happened for the page's notice. `progress` hears the project each update is
/// downloading.
pub(super) fn auto_update(
    targets: &[AutoTarget],
    enabled: bool,
    batch: &horizon::auto::Batch,
    progress: &dyn Fn(&str),
) -> Vec<String> {
    let mut lines = Vec::new();
    for t in targets {
        let Some(ctx) = auto_context(&t.instance) else {
            continue;
        };
        let report =
            horizon::auto::run(&t.instance.home, &ctx, enabled, batch.stop(), &|line, _| {
                progress(line)
            });
        if let Some(report) = report {
            lines.extend(report.lines());
        }
    }
    lines
}

/// The registry updates of `target` before its game starts ([`horizon::auto::at_play`]): the
/// lines for the page's notice, and whether the updates run again once the game exits.
pub(super) fn auto_update_at_play(
    target: &AutoTarget,
    enabled: bool,
    progress: &dyn Fn(&str),
) -> (Vec<String>, bool) {
    let Some(ctx) = auto_context(&target.instance) else {
        return (Vec::new(), false);
    };
    let (report, after_exit) =
        horizon::auto::at_play(&target.instance.home, &ctx, enabled, &|line, _| {
            progress(line)
        });
    (report.map(|r| r.lines()).unwrap_or_default(), after_exit)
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
fn toasts(done: &str) -> bool {
    !done.contains('\n') && done.chars().count() <= 80
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_short_line_passes_as_a_toast() {
        assert!(toasts("Installed Sodium"));
        assert!(!toasts("Updated Sodium\nCouldn't update Iris: offline"));
        assert!(!toasts(&"Installed Sodium, Iris, Lithium and ".repeat(4)));
    }

    use super::*;

    #[gpui::test]
    fn same_named_worlds_keep_distinct_data_pack_destinations(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            let first = Path::new("saves").join("New World");
            let second = Path::new("saves").join("New World (1)");
            mods.worlds = vec![
                (first.clone(), "New World".into()),
                (second.clone(), "New World".into()),
            ];

            mods.world = Some(second.clone());
            let (path, name) = mods.selected_world().expect("selected world");
            assert_eq!(path, &second);
            assert_eq!(name, "New World");
            assert_ne!(world_picker_folder(&first), world_picker_folder(path));
            assert!(world_picker_folder(path).contains("New World (1)"));
        });
    }

    fn offer(number: &str, back: bool) -> installed::Offer {
        installed::Offer {
            number: number.into(),
            back,
        }
    }

    #[test]
    fn a_mod_only_goes_back_to_the_version_the_player_agreed_to() {
        let app = horizon_entry("app", "2.0.0");
        let run = |yes: bool| {
            let asked = std::cell::RefCell::new(Vec::new());
            let ask = |old: &installed::Entry, to: &str| {
                asked.borrow_mut().push(go_back_question(old, to));
                yes
            };
            let done = install_asking(None, &ask, &|refusal| match refusal(&app, "1.4.0") {
                Some(why) => Err(why),
                None => Ok(vec![horizon_entry("app", "1.4.0")]),
            });
            let asked = asked.into_inner();
            assert_eq!(asked.len(), 1);
            assert!(asked[0].contains("2.0.0") && asked[0].contains("1.4.0"));
            done
        };
        assert!(run(false).is_err());
        assert_eq!(run(true).unwrap()[0].version, "1.4.0");
    }

    #[test]
    fn update_all_leaves_out_a_step_back() {
        let offered = named_version("1.0.0");
        for (installed, label, all) in [
            ("2.0.0", "Install 1.0.0 for this Horizon version", false),
            ("0.9.0", "Update to 1.0.0", true),
        ] {
            let entry = horizon_entry("app", installed);
            let offer = installed::Offer::new(&entry, &offered);
            assert_eq!(offer.label(), label);
            let updates = HashMap::from([((SourceId::Horizon, "app".to_owned()), offer)]);
            assert_eq!(goes_forward(&updates, &entry), all, "{installed}");
        }
    }

    fn horizon_entry(id: &str, version: &str) -> installed::Entry {
        serde_json::from_value(serde_json::json!({
            "source": "horizon", "kind": "mod", "project": id, "slug": id,
            "title": "App", "version": version, "number": version,
            "file": format!("horizon-mods/{id}.hmod"), "checksum": "", "page": ""
        }))
        .unwrap()
    }

    fn named_version(number: &str) -> browser::Version {
        browser::Version {
            id: number.into(),
            number: number.into(),
            published: String::new(),
            game_versions: Vec::new(),
            loaders: Vec::new(),
            files: Vec::new(),
            required: Vec::new(),
            optional: Vec::new(),
            dependencies: Vec::new(),
            pinned: Vec::new(),
            blocked: None,
        }
    }

    #[test]
    fn stale_discovery_keeps_only_offers_for_the_still_installed_versions() {
        let entries = ["updated", "unchanged"].map(|id| serde_json::json!({
                "source": "modrinth", "kind": "resource-pack", "project": id, "slug": id,
                "title": id, "version": if id == "updated" { "v2" } else { "v1" },
                "number": "1", "file": format!("resourcepacks/{id}.zip"), "checksum": "", "page": ""
        }));
        let installed: installed::Installed =
            serde_json::from_value(serde_json::json!({ "entries": entries })).unwrap();
        let found = ["updated", "unchanged", "removed"]
            .into_iter()
            .map(|id| {
                (
                    (SourceId::Modrinth, id.into()),
                    UpdateOffer {
                        installed_version: "v1".into(),
                        offer: offer("2", false),
                    },
                )
            })
            .collect();
        assert_eq!(
            current_offers(found, &installed),
            HashMap::from([((SourceId::Modrinth, "unchanged".into()), offer("2", false))])
        );
    }

    #[test]
    fn modrinth_shader_install_names_the_shader_packs_menu() {
        let shader = pack_install_notice(PackKind::Shader, SourceId::Modrinth, "Example");
        assert!(shader.contains("Options > Video Settings > Shaders > Shader Packs"));
        let resource = pack_install_notice(PackKind::ResourcePack, SourceId::Modrinth, "Example");
        assert!(resource.contains("Options > Resource Packs"));
    }

    fn project(kind: PackKind, source: SourceId) -> Project {
        named_project(kind, source, "example", "Example")
    }

    fn named_project(kind: PackKind, source: SourceId, id: &str, title: &str) -> Project {
        Project {
            source,
            id: id.into(),
            slug: id.into(),
            title: title.into(),
            summary: String::new(),
            author: String::new(),
            downloads: 0,
            page: String::new(),
            icon: None,
            license: String::new(),
            kind,
            game_versions: Vec::new(),
            loaders: Vec::new(),
            built_for: None,
            blocked: None,
        }
    }

    #[gpui::test]
    fn unfiltered_registry_keeps_blocked_mods_without_offering_install(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            mods.source = SourceId::Horizon;
            mods.set_kind(PackKind::Mod);
            let mut app = project(PackKind::Mod, SourceId::Horizon);
            app.blocked = Some("Requires Core Lib ^2: Taken down: withdrawn".into());
            mods.results.push(app);
            assert!(mods.shown().is_empty());
            mods.browse.filters.works_on = false;
            assert_eq!(mods.shown(), [0]);
            let app = &mods.results[0];
            assert!(!mods.checking(app));
            assert_eq!(mods.support(app).reason(), app.blocked.as_deref());
        });
    }

    #[gpui::test]
    fn shader_filter_can_reveal_other_apis_only_in_the_registry(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            mods.set_kind(PackKind::Shader);
            let mut shader = project(PackKind::Shader, SourceId::Horizon);
            shader.blocked = Some("Needs another shader API".into());
            mods.results.push(shader);
            assert!(mods.can_filter_build());
            assert!(mods.new_query().filters.works_on);
            assert!(mods.shown().is_empty());
            mods.browse.filters.works_on = false;
            assert_eq!(mods.shown(), [0]);
            assert!(!mods.support(&mods.results[0]).installable());
            mods.source = SourceId::Modrinth;
            assert!(!mods.can_filter_build());
            assert!(mods.shown().is_empty());
        });
    }

    #[gpui::test]
    fn a_project_asked_for_by_name_stays_listed_when_it_doesnt_run(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            mods.set_kind(PackKind::ResourcePack);
            assert_eq!(mods.source(), SourceId::Modrinth);
            let mut p = project(mods.kind, mods.source());
            p.blocked = Some("Incompatible".into());
            for (text, listed) in [("pvc-plus", false), ("#", false), ("#pvc-plus", true)] {
                mods.text.set(text.into());
                mods.start_search(false);
                mods.results = vec![p.clone()];
                assert_eq!(mods.shown().len(), usize::from(listed), "{text}");
            }
            assert!(!mods.support(&p).installable());
            // Typing on doesn't change what the results came from.
            mods.text.set("something else".into());
            assert_eq!(mods.shown(), [0]);
        });
    }

    #[gpui::test]
    fn cleared_resource_pack_search_scans_with_the_submitted_filters(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            mods.set_kind(PackKind::ResourcePack);
            assert_eq!(mods.source(), SourceId::Modrinth);
            mods.text.set("stone".into());
            mods.browse.filters.categories.push("realistic".into());
            mods.start_search(false);
            let mut rejected = project(mods.kind, mods.source());
            rejected.blocked = Some("Incompatible".into());
            mods.results = vec![rejected.clone(); PAGE];
            mods.next_offset = Some(PAGE);
            assert_eq!(mods.next_default_page(), None);

            mods.text.set(String::new());
            mods.start_search(true);
            assert_eq!(mods.next_default_page(), Some(PAGE));
            let submitted = mods.begin_page(PAGE).unwrap();
            mods.text.set("unsubmitted edit".into());
            mods.error = Some("connection interrupted".into());
            let offset = mods.submitted.as_ref().unwrap().offset;
            assert_eq!(mods.begin_page(offset), Some(submitted.clone()));
            assert!(submitted.text.is_empty());
            assert_eq!(submitted.filters.categories, ["realistic"]);
            assert!(mods.error.is_none() && mods.searching);

            mods.results.resize(2 * PAGE, rejected.clone());
            mods.next_offset = Some(2 * PAGE);
            assert_eq!(mods.next_default_page(), Some(2 * PAGE));
            mods.results.resize(DEFAULT_SCAN_PAGES * PAGE, rejected);
            mods.next_offset = Some(DEFAULT_SCAN_PAGES * PAGE);
            assert_eq!(mods.next_default_page(), None);
            assert_eq!(mods.next_offset, Some(DEFAULT_SCAN_PAGES * PAGE));
            mods.results.truncate(PAGE);
            mods.next_offset = Some(2 * PAGE);
            mods.results.push(project(mods.kind, mods.source()));
            assert_eq!(mods.next_default_page(), None);
            mods.reset_browse_context();
            assert!(mods.begin_page(PAGE).is_none());
        });
    }

    #[gpui::test]
    fn pack_scan_respects_show_everything_and_instance_routing(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            for kind in [PackKind::DataPack, PackKind::ResourcePack] {
                mods.set_kind(kind);
                mods.submitted = Some(mods.new_query());
                assert!(mods.filtered_pack_defaults());
                mods.toggle_everything();
                mods.submitted = Some(mods.new_query());
                assert!(!mods.filtered_pack_defaults());
            }
            for kind in [PackKind::Mod, PackKind::Shader, PackKind::Modpack] {
                mods.set_kind(kind);
                mods.submitted = Some(mods.new_query());
                assert!(!mods.filtered_pack_defaults());
            }
            mods.set_kind(PackKind::ResourcePack);
            mods.set_target(
                Some("java".into()),
                None,
                Some(Target {
                    minecraft: "1.21.1".into(),
                    loader: Some("fabric".into()),
                }),
            );
            mods.submitted = Some(mods.new_query());
            assert!(!mods.filtered_pack_defaults());
        });
    }

    #[gpui::test]
    fn a_registry_gap_stays_visible_but_cannot_be_installed_while_checking_or_unchecked(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            let mut p = project(PackKind::Mod, SourceId::Horizon);
            p.loaders.push(horizon::LOADER.into());
            p.game_versions.push(browser::GAME.into());
            mods.results.push(p.clone());
            assert_eq!(mods.shown(), [0]);
            assert!(mods.checking(&p));
            assert!(!mods.support(&p).installable());
            assert_eq!(mods.fit_label(&p), Some("Checking"));
            mods.about.insert(p.id.clone(), None);
            assert!(!mods.checking(&p));
            assert!(!mods.support(&p).installable());
            assert_eq!(mods.fit_label(&p), Some("Unchecked"));
            assert_eq!(mods.shown(), [0]);
            let old = Arc::downgrade(&mods.discovery);
            mods.set_target(Some("other".into()), None, None);
            assert!(old.upgrade().is_none());
            assert!(mods.checking(&p));
        });
    }

    #[gpui::test]
    fn a_check_of_an_earlier_page_request_cannot_replace_the_new_offers(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            let p = project(PackKind::Mod, SourceId::Horizon);
            mods.results.push(p.clone());
            mods.submitted = Some(mods.new_query());
            mods.begin_page(0).unwrap();
            let slow = Arc::downgrade(&mods.discovery);
            mods.found_about(&slow, p.id.clone(), None);
            assert!(!mods.checking(&p));

            // The same page again, as when the game's description arrives, and over another page.
            for pages in [&[0][..], &[PAGE, 0]] {
                for offset in pages {
                    mods.begin_page(*offset).unwrap();
                    assert!(mods.checking(&p), "the old answer is gone");
                }
                mods.found_about(&slow, p.id.clone(), None);
                assert!(mods.checking(&p), "and the old check can't bring it back");
                let new = Arc::downgrade(&mods.discovery);
                mods.found_about(&new, p.id.clone(), None);
                assert!(!mods.checking(&p));
            }
        });
    }

    #[gpui::test]
    fn late_palette_results_cannot_replace_the_reopened_or_retargeted_commands(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::glass_palette::Palette;
        cx.update(|cx| {
            let result = || vec![project(PackKind::Mod, SourceId::Horizon)];
            let stale = Palette::new(cx.focus_handle()).begin_mods("example");
            let mut palette = Palette::new(cx.focus_handle());
            let current = palette.begin_mods("example");
            assert!(palette.accept_mods(&current, result()));
            assert!(!palette.accept_mods(&stale, Vec::new()));
            assert_eq!(palette.mods[0].title, "Example");
            palette.reset_mods();
            assert!(!palette.accept_mods(&current, result()));
            assert!(palette.mods.is_empty());
            let old = palette.begin_mods("example");
            palette.begin_mods("other");
            assert!(!palette.accept_mods(&old, result()));
            assert!(palette.mods.is_empty());
        });
    }

    #[gpui::test]
    fn palette_install_is_independent_of_the_active_pack_tab(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            mods.set_kind(PackKind::ResourcePack);
            let registry_mod = Box::new(project(PackKind::Mod, SourceId::Horizon));
            let browse = InstallRequest::Browse(registry_mod.clone());
            let palette = InstallRequest::Palette(registry_mod);
            assert_eq!(mods.source(), SourceId::Modrinth);
            assert_eq!(mods.install_kind(&browse), None);
            let kind = mods.install_kind(&palette).unwrap();
            let (source, _) = palette.item();
            assert!(can_install_in(kind, source, None));

            let java = Target {
                minecraft: "1.21.1".into(),
                loader: Some("fabric".into()),
            };
            assert!(!can_install_in(kind, source, Some(&java)));
        });
    }

    #[gpui::test]
    fn changing_build_on_the_same_instance_refreshes_the_registry(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            mods.set_target(Some("home".into()), None, None);
            for kind in [PackKind::Mod, PackKind::Shader] {
                mods.set_kind(kind);
                mods.set_build(Some("build-a".into()));
                mods.text.set("glow".into());
                mods.browse.filters.tags = vec!["bright".into()];
                mods.submitted = Some(mods.new_query());
                mods.begin_page(PAGE).unwrap();
                let mut row = project(kind, SourceId::Horizon);
                row.loaders.push(horizon::LOADER.into());
                row.game_versions.push(browser::GAME.into());
                mods.results.push(row);
                mods.about.insert("example".into(), None);
                mods.next_offset = Some(2 * PAGE);
                assert!(mods.picked_project().is_some());
                let search = mods.search;
                mods.set_build(Some("build-a".into()));
                assert!(mods.asked && !mods.results.is_empty());

                mods.set_build(Some("build-b".into()));
                assert!(!mods.asked);
                assert_ne!(mods.search, search);
                assert!(mods.submitted.is_none() && !mods.searching && mods.about.is_empty());
                assert!(mods.results.is_empty() && mods.next_offset.is_none());
                mods.searched = true;
                assert!(mods.picked_project().is_none());
                let next = mods.new_query();
                assert_eq!(next.offset, 0);
                assert_eq!(next.text, "glow");
                assert_eq!(next.filters.tags, ["bright"]);
            }
        });
    }

    #[gpui::test]
    fn empty_results_after_switching_instances_drop_the_cached_card(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            mods.set_target(Some("horizon".into()), Some(PathBuf::from("horizon")), None);
            mods.set_kind(PackKind::Shader);
            mods.source = SourceId::Modrinth;
            let mut project = project(PackKind::Shader, SourceId::Modrinth);
            project.loaders.push("iris".into());
            mods.results.push(project);
            mods.searched = true;
            assert!(mods.picked_project().is_some());
            mods.results.clear();
            assert!(mods.picked_project().is_some());

            let java = Target {
                minecraft: "1.21.1".into(),
                loader: Some("fabric".into()),
            };
            mods.set_target(
                Some("fabric".into()),
                Some(PathBuf::from("fabric")),
                Some(java.clone()),
            );
            mods.searched = true;
            assert!(mods.picked_project().is_none());
            assert!(mods.shown.is_none());
            assert!(!can_install_in(
                PackKind::Shader,
                SourceId::Modrinth,
                Some(&java)
            ));
            assert!(can_install_in(
                PackKind::ResourcePack,
                SourceId::Modrinth,
                Some(&java)
            ));
            assert!(can_install_in(PackKind::Shader, SourceId::Modrinth, None));
        });
    }

    #[gpui::test]
    fn pack_tabs_show_source_controls_for_the_right_context(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            let java = Target {
                minecraft: "1.21.1".into(),
                loader: Some("fabric".into()),
            };
            for (kind, default, switch, everything, java_source) in [
                (
                    PackKind::Mod,
                    SourceId::Horizon,
                    false,
                    false,
                    SourceId::Modrinth,
                ),
                (
                    PackKind::Modpack,
                    SourceId::Horizon,
                    false,
                    false,
                    SourceId::Horizon,
                ),
                (
                    PackKind::ResourcePack,
                    SourceId::Modrinth,
                    true,
                    true,
                    SourceId::Modrinth,
                ),
                (
                    PackKind::Shader,
                    SourceId::Horizon,
                    true,
                    false,
                    SourceId::Horizon,
                ),
                (
                    PackKind::DataPack,
                    SourceId::Modrinth,
                    true,
                    true,
                    SourceId::Horizon,
                ),
            ] {
                assert_eq!(source_for(kind), default);
                mods.kind = kind;
                for picked in [SourceId::Horizon, SourceId::Modrinth] {
                    mods.source = picked;
                    mods.java = None;
                    assert_eq!(mods.source(), if switch { picked } else { default });
                    assert_eq!(
                        switches(kind, mods.java.is_some()),
                        switch,
                        "{kind:?} {picked:?}"
                    );
                    assert_eq!(
                        mods.can_show_everything(),
                        everything && picked == SourceId::Modrinth,
                        "{kind:?} {picked:?}"
                    );

                    mods.java = Some(java.clone());
                    assert_eq!(mods.source(), java_source);
                    assert!(
                        !switches(kind, mods.java.is_some()),
                        "Java {kind:?} {picked:?}"
                    );
                    assert!(!mods.can_show_everything(), "Java {kind:?} {picked:?}");
                }
            }
        });
    }

    #[gpui::test]
    fn resetting_browse_keeps_the_drawer_open_and_clears_filters(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            mods.browse.show_filters = true;
            mods.browse.filters.categories.push("decoration".into());

            mods.reset_browse_context();

            assert!(mods.browse.show_filters);
            assert_eq!(mods.browse.filters.picked(), 0);
        });
    }

    #[gpui::test]
    fn turning_off_show_everything_removes_filters_that_become_unavailable(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            for kind in [PackKind::ResourcePack, PackKind::DataPack] {
                mods.kind = kind;
                mods.everything = true;
                let filters = &mut mods.browse.filters;
                filters.game_version = Some("1.21.1".into());
                filters.categories = vec!["decoration".into()];
                if kind == PackKind::ResourcePack {
                    filters.categories.push("modded".into());
                }

                mods.toggle_everything();

                assert!(!mods.everything);
                let filters = &mods.browse.filters;
                assert_eq!(filters.game_version, None);
                assert!(!filters.other_version());
                assert_eq!(filters.categories, ["decoration"]);
                assert_eq!(filters.picked(), 1);
            }
        });
    }

    #[test]
    fn counts_and_checksums_read_short() {
        assert_eq!(count(999), "999");
        assert_eq!(count(1_500), "1.5k");
        assert_eq!(count(51_404_735), "51.4M");
        let sum = format!("SHA-512:{}", "ab".repeat(64));
        assert_eq!(short_sum(&sum), "SHA-512 abababababab…abababab");
        assert_eq!(short_sum("SHA-1:abcd"), "SHA-1:abcd");
    }

    #[test]
    fn show_everything_lists_what_doesnt_run() {
        let project = |id: &str| Project {
            game_versions: vec!["26.3".into()],
            loaders: vec!["fabric".into()],
            ..named_project(PackKind::Mod, SourceId::Modrinth, id, id)
        };
        let results: Vec<Project> = ["fabric-api", "ferrite-core", "sodium", "fresh"]
            .into_iter()
            .map(project)
            .collect();
        // The verdicts the jar checks gave; `fresh` is still being checked.
        let support = |p: &Project| match p.id.as_str() {
            "fabric-api" | "sodium" => Support::No("Uses mixins.".into()),
            "ferrite-core" => Support::Works,
            _ => Support::Partial("Checking its jar…".into()),
        };
        assert_eq!(shown(&results, false, support), [1, 3]);
        assert_eq!(shown(&results, true, support), [0, 1, 2, 3]);
    }

    #[gpui::test]
    fn java_instance_hides_horizon_shaders_unless_show_everything_is_on(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            let shader = Project {
                source: SourceId::Horizon,
                id: "aurora".into(),
                slug: "aurora".into(),
                title: "Aurora".into(),
                summary: String::new(),
                author: String::new(),
                downloads: 0,
                page: String::new(),
                icon: None,
                license: String::new(),
                kind: PackKind::Shader,
                game_versions: vec!["26.3".into()],
                loaders: vec!["horizon".into()],
                built_for: None,
                blocked: None,
            };
            mods.kind = PackKind::Shader;
            mods.results = vec![shader];
            mods.java = Some(Target {
                minecraft: "1.21.1".into(),
                loader: Some("fabric".into()),
            });
            assert!(mods.shown().is_empty());
            mods.everything = true;
            assert_eq!(mods.shown(), [0]);
        });
    }

    #[test]
    fn pagination_windowing_and_totals() {
        use PageItem::{Ellipsis as E, Page as P};

        assert_eq!(total_pages(None, PAGE), None);
        assert_eq!(total_pages(Some(0), PAGE), Some(1));
        assert_eq!(total_pages(Some(20), PAGE), Some(1));
        assert_eq!(total_pages(Some(21), PAGE), Some(2));
        assert_eq!(total_pages(Some(234), PAGE), Some(12));

        assert_eq!(page_items(0, 0), vec![]);
        assert_eq!(page_items(0, 1), vec![P(0)]);
        assert_eq!(
            page_items(2, 7),
            vec![P(0), P(1), P(2), P(3), P(4), P(5), P(6)]
        );
        // Near start (12 pages, 0-indexed 0..=11)
        assert_eq!(page_items(0, 12), vec![P(0), P(1), P(2), P(3), E, P(11)]);
        assert_eq!(page_items(2, 12), vec![P(0), P(1), P(2), P(3), E, P(11)]);
        // Page 4 (index 3): no degenerate ellipsis for single page 2
        assert_eq!(
            page_items(3, 12),
            vec![P(0), P(1), P(2), P(3), P(4), E, P(11)]
        );
        // Middle: `1 … 4 [5] 6 … 12` (0-indexed: `0 … 3 [4] 5 … 11`)
        assert_eq!(page_items(4, 12), vec![P(0), E, P(3), P(4), P(5), E, P(11)]);
        // Page 9 (index 8): no degenerate ellipsis for single page 11
        assert_eq!(
            page_items(8, 12),
            vec![P(0), E, P(7), P(8), P(9), P(10), P(11)]
        );
        // Near end
        assert_eq!(page_items(11, 12), vec![P(0), E, P(8), P(9), P(10), P(11)]);

        assert_eq!(
            pagination_indicator(0, Some(12), Some(234)),
            "Page 1 of 12 (234)"
        );
        assert_eq!(pagination_indicator(2, None, None), "Page 3");
    }

    #[gpui::test]
    fn explicit_page_choice_does_not_auto_scan_past_empty_page(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let mut mods = Mods::new(cx);
            mods.kind = PackKind::ResourcePack;
            mods.source = SourceId::Modrinth;

            let compatible = Project {
                game_versions: vec!["26.3".into()],
                loaders: vec!["minecraft".into()],
                ..named_project(
                    PackKind::ResourcePack,
                    SourceId::Modrinth,
                    "faithful",
                    "Faithful",
                )
            };

            // Fresh default search on page 1 (offset 0) with no compatible results
            // auto-scans forward to page 2 (offset PAGE).
            mods.start_search(false);
            let (next, _) = mods.finish_page(
                0,
                browser::SearchPage {
                    projects: Vec::new(),
                    next_offset: Some(PAGE),
                    total: Some(PAGE * 2),
                },
            );
            assert_eq!(next, Some(PAGE));

            // Page 2 has compatible results, ending the auto-scan.
            let (next, _) = mods.finish_page(
                PAGE,
                browser::SearchPage {
                    projects: vec![compatible],
                    next_offset: None,
                    total: Some(PAGE * 2),
                },
            );
            assert_eq!(next, None);
            assert_eq!(mods.page, 1);

            // Explicitly choosing Previous (page 1 / offset 0) must stay on page 1
            // even when its response is empty, instead of bouncing back to page 2.
            let offset = mods.select_page(0);
            assert_eq!(offset, 0);
            let (next, _) = mods.finish_page(
                offset,
                browser::SearchPage {
                    projects: Vec::new(),
                    next_offset: Some(PAGE),
                    total: Some(PAGE * 2),
                },
            );
            assert_eq!(next, None);
            assert_eq!(mods.page, 0);
        });
    }
}
