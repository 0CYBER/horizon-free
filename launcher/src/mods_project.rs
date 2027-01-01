//! The Mods page's project page, search filters and project icons (`horizon_launcher::browser`:
//! `details` for the data, `images` for the icons and gallery). Drawn only with the launcher's
//! shared components, so a restyle of those restyles this.
//!
//! - A result's title opens its page inside the launcher: icon, author, downloads, followers,
//!   licence, how well it runs and Install, then Description (Markdown), Gallery, Versions and
//!   the project's links.
//! - Filters: sort, loader, game version, environment and categories, with the values the
//!   source lists for the kind.
//! - Icons and gallery images come from the source's image servers at run time, cached on disk;
//!   a placeholder stands in until one arrives.
use super::mods_page::{Checking, Event};
use super::*;
use crate::a11y::A11yName;
use crate::glass_ui::{self as ui, white};
use gpui::img;
use horizon_launcher::browser::{
    self,
    details::{self, Dependency, DependencyKind, Details, Environment, Filters, Image, Sort, Tags},
    horizon, images, java, Kind as PackKind, Project, SourceId, Support, Version,
};
use horizon_theme::glass::{fill, ink};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// Category and tag names from Modrinth / CurseForge, present in code so the i18n
/// tables can provide translations for them without failing the unused strings test.
const CATEGORY_NAMES: &[&str] = &[
    "adventure",
    "audio",
    "blocks",
    "combat",
    "core shaders",
    "cursed",
    "decoration",
    "economy",
    "entities",
    "environment",
    "equipment",
    "food",
    "fonts",
    "game mechanics",
    "gui",
    "items",
    "locale",
    "magic",
    "management",
    "minigame",
    "mobs",
    "modded",
    "models",
    "optimization",
    "realistic",
    "simplistic",
    "social",
    "storage",
    "technology",
    "themed",
    "transportation",
    "tweaks",
    "utility",
    "vanilla like",
    "worldgen",
];

/// A category's name in the launcher's language: the tables' translation of its words where they
/// have one (Modrinth's names), else the name playhorizon.dev gives it.
fn category_name(slug: &str) -> String {
    if slug
        .strip_suffix("x-")
        .is_some_and(|size| size.parse::<u32>().is_ok())
    {
        return slug.to_owned();
    }
    let words = slug.replace('-', " ");
    let said = tr(&words);
    if said == words {
        return details::category_label(slug);
    }
    let mut chars = said.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// One of the registry's tags as a chip shows it.
fn tag_name(tag: &str) -> String {
    format!("#{tag}")
}

/// A project page's tabs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tab {
    Description,
    Gallery,
    Versions,
}

const TABS: [(Tab, &str); 3] = [
    (Tab::Description, "Description"),
    (Tab::Gallery, "Gallery"),
    (Tab::Versions, "Versions"),
];

/// The open project page.
pub(super) struct Opened {
    pub(super) project: Project,
    /// The open page's own check, separate from search results.
    pub(super) about: Option<Option<horizon::fit::About>>,
    /// The project is as its source has it. Not yet for one opened from the installed list,
    /// which keeps no versions or loaders: how well it runs is not judged until then.
    looked_up: bool,
    request: u64,
    tab: Tab,
    details: Option<Result<Arc<Details>, String>>,
    versions: Option<Result<Arc<[ProjectVersion]>, String>>,
    pub(super) pack_review: Option<Result<browser::installed::PackReview, String>>,
    pub(super) version_list: cull::Cull,
    checked_versions: HashMap<String, horizon_port_pack::check::Verdict>,
    /// The gallery image shown large.
    shot: usize,
}

/// Cached verdicts are read with the version request, never while drawing a frame.
#[derive(Clone)]
pub(super) struct ProjectVersion {
    version: Version,
    verdict: Option<horizon_port_pack::check::Verdict>,
}

/// The project page, filters and images' share of the Mods page's state.
#[derive(Default)]
pub(super) struct Browse {
    pub(super) open: Option<Opened>,
    request: u64,
    pub(super) filters: Filters,
    pub(super) show_filters: bool,
    /// The Sort by dropdown's list is open.
    pub(super) sort_menu: bool,
    tags: HashMap<(SourceId, PackKind), Tags>,
    tags_asked: HashSet<(SourceId, PackKind)>,
    /// Images on disk, by URL and size: ready, loading in the background, or unavailable.
    images: HashMap<(String, u32), markdown::ImageState>,
    image_queue: Option<std::sync::mpsc::Sender<(String, u32)>>,
    /// Cached project details (for sidebar dependency preview & reopening).
    details_cache: HashMap<(SourceId, String), Result<Arc<Details>, String>>,
    details_asked: HashSet<(SourceId, String)>,
}

impl Browse {
    pub(super) fn cached_details(&self, source: SourceId, id: &str) -> Option<&Arc<Details>> {
        self.details_cache
            .get(&(source, id.to_owned()))
            .and_then(|r| r.as_ref().ok())
    }

    pub(super) fn details_failed(&self, source: SourceId, id: &str) -> bool {
        matches!(
            self.details_cache.get(&(source, id.to_owned())),
            Some(Err(_))
        )
    }

    /// Whether the open project is as its source has it.
    pub(super) fn looked_up(&self) -> bool {
        self.open.as_ref().is_none_or(|open| open.looked_up)
    }

    /// The open project as its source has it, in place of what the installed list kept of it.
    fn load_project(&mut self, request: u64, project: Project) -> bool {
        let open = self.open.as_mut().filter(|o| o.request == request);
        open.is_some_and(|open| {
            open.project = project;
            open.looked_up = true;
            true
        })
    }

    fn load_versions(&mut self, request: u64, versions: Result<Vec<ProjectVersion>, String>) {
        if let Some(open) = self.open.as_mut().filter(|o| o.request == request) {
            open.versions = Some(versions.map(Arc::from));
            open.apply_checks();
            open.version_list.reset();
        }
    }
}

/// What the background sends this module.
pub(super) enum Loaded {
    Project(u64, Box<Project>),
    OpenedAbout(u64, Option<Box<horizon::fit::About>>),
    Details((SourceId, String), Result<Arc<Details>, String>),
    Versions(u64, Result<Vec<ProjectVersion>, String>),
    PackReview(u64, Result<browser::installed::PackReview, String>),
    Checked(
        (SourceId, String),
        String,
        horizon_port_pack::check::Verdict,
    ),
    Image((String, u32), Option<PathBuf>),
    Tags((SourceId, PackKind), Result<Tags, String>),
}

/// Images fetched at once.
const IMAGE_WORKERS: usize = 4;

#[derive(Debug, Default, PartialEq, Eq)]
struct FilterSections {
    loader: bool,
    game_version: bool,
    environment: bool,
    tags: bool,
    group_categories: bool,
    hide_modded: bool,
}

impl FilterSections {
    fn for_browse(source: SourceId, kind: PackKind, java: bool, everything: bool) -> Self {
        match (source, kind) {
            (SourceId::Horizon, _) => Self {
                tags: true,
                ..Self::default()
            },
            (_, _) if java => Self {
                environment: kind == PackKind::Mod,
                group_categories: kind == PackKind::ResourcePack,
                ..Self::default()
            },
            (SourceId::Modrinth, PackKind::ResourcePack) => Self {
                game_version: everything,
                group_categories: true,
                hide_modded: !everything,
                ..Self::default()
            },
            (SourceId::Modrinth, PackKind::Shader) => Self {
                group_categories: true,
                ..Self::default()
            },
            (SourceId::Modrinth, PackKind::DataPack) => Self {
                game_version: everything,
                ..Self::default()
            },
            _ => Self {
                loader: true,
                game_version: true,
                environment: true,
                ..Self::default()
            },
        }
    }
}

/// Why nothing of `source` loads: this launcher has no way to ask it.
fn unavailable(source: SourceId) -> String {
    match source {
        SourceId::CurseForge => tr(browser::CURSEFORGE_UNAVAILABLE).into(),
        _ => trf("{source} isn't set up.", &[("source", source.label())]),
    }
}

/// What an opened page asks its project's source for.
struct PageRequest {
    request: u64,
    looked_up: bool,
    needs_review: bool,
    everything: bool,
}

impl PageRequest {
    /// Loads the page of `project` from `source`, sending each part as it is there. A source that
    /// is missing or fails sends its error for every part, so none of them stays loading.
    fn load(
        &self,
        source: Option<Box<dyn browser::Source>>,
        project: Project,
        send: &dyn Fn(Loaded),
    ) {
        let key = (project.source, project.id.clone());
        let found = source
            .ok_or_else(|| unavailable(project.source))
            .and_then(|source| {
                if self.looked_up {
                    return Ok((source, project));
                }
                let mut found = source.project(&project.id)?;
                // Modrinth lists some data packs as mods.
                if project.kind == PackKind::DataPack {
                    found = found.as_datapack();
                }
                send(Loaded::Project(self.request, Box::new(found.clone())));
                Ok((source, found))
            });
        let (source, p) = match found {
            Ok(found) => found,
            Err(error) => {
                send(Loaded::Details(key, Err(error.clone())));
                if self.needs_review {
                    send(Loaded::PackReview(self.request, Err(error.clone())));
                }
                send(Loaded::Versions(self.request, Err(error)));
                return;
            }
        };
        send(Loaded::Details(key, source.details(&p).map(Arc::new)));
        let versions = source.versions(&p);
        if self.needs_review {
            let review = versions
                .as_ref()
                .map_err(String::clone)
                .and_then(|versions| {
                    browser::installed::review_resource_pack(
                        &*source,
                        &p,
                        versions,
                        self.everything,
                    )
                });
            send(Loaded::PackReview(self.request, review));
        }
        let v = versions.map(|versions| {
            let home = backend::game_home();
            versions
                .into_iter()
                .map(|version| {
                    let verdict = version.file().and_then(|file| {
                        (p.kind == PackKind::Mod)
                            .then(|| java::cached(&home, file))
                            .flatten()
                            .map(|check| check.verdict)
                    });
                    ProjectVersion { version, verdict }
                })
                .collect()
        });
        send(Loaded::Versions(self.request, v));
    }
}

impl Launcher {
    pub(super) fn mods_loaded(&mut self, loaded: Loaded) {
        let loaded = match loaded {
            Loaded::Project(request, project) => {
                if self.mods.browse.load_project(request, (*project).clone()) {
                    self.mods_opened_about(request, &project);
                    self.mods_check(vec![*project]);
                }
                return;
            }
            loaded => loaded,
        };
        let b = &mut self.mods.browse;
        fn open<'a>(b: &'a mut Browse, key: &(SourceId, String)) -> Option<&'a mut Opened> {
            b.open
                .as_mut()
                .filter(|o| (o.project.source, &o.project.id) == (key.0, &key.1))
        }
        match loaded {
            Loaded::Project(..) => {}
            Loaded::OpenedAbout(request, about) => {
                if let Some(o) = b.open.as_mut().filter(|o| o.request == request) {
                    o.about = Some(about.map(|mut about| {
                        about.refresh_language();
                        *about
                    }));
                }
            }
            Loaded::Details(key, d) => {
                b.details_cache.insert(key.clone(), d.clone());
                if let Some(o) = open(b, &key) {
                    o.details = Some(d);
                }
            }
            Loaded::Versions(request, v) => b.load_versions(request, v),
            Loaded::PackReview(request, review) => {
                if let Some(o) = b.open.as_mut().filter(|o| o.request == request) {
                    o.pack_review = Some(review);
                }
            }
            Loaded::Checked(key, version, verdict) => {
                if let Some(o) = open(b, &key) {
                    o.checked_versions.insert(version, verdict);
                    o.apply_checks();
                }
            }
            Loaded::Image(key, path) => {
                // A refresh that failed (offline) keeps the cached image.
                match path {
                    Some(p) => {
                        b.images.insert(key, markdown::ImageState::Ready(p));
                    }
                    None if !matches!(b.images.get(&key), Some(markdown::ImageState::Ready(_))) => {
                        b.images.insert(key, markdown::ImageState::Unavailable);
                    }
                    None => {}
                }
            }
            Loaded::Tags(key, Ok(tags)) => {
                b.tags.insert(key, tags);
            }
            Loaded::Tags(_, Err(_)) => {}
        }
    }

    /// Fetches project details once in the background (for sidebar dependency previews).
    pub(super) fn mods_ensure_details(&mut self, project: &Project) {
        let key = (project.source, project.id.clone());
        if self.mods.browse.details_cache.contains_key(&key)
            || !self.mods.browse.details_asked.insert(key.clone())
        {
            return;
        }
        let tx = self.mods.tx.clone();
        let p = project.clone();
        std::thread::spawn(move || {
            let d = browser::source(p.source)
                .ok_or_else(|| unavailable(p.source))
                .and_then(|source| source.details(&p))
                .map(Arc::new);
            let _ = tx.send(Event::Loaded(Loaded::Details(key, d)));
        });
    }

    /// Retries a previously failed project details preview fetch.
    pub(super) fn mods_retry_details(&mut self, project: &Project) {
        let key = (project.source, project.id.clone());
        self.mods.browse.details_cache.remove(&key);
        self.mods.browse.details_asked.remove(&key);
        self.mods_ensure_details(project);
    }

    /// Whether a dependency id is already installed in the current instance for `source`.
    pub(super) fn dependency_is_installed(&self, source: SourceId, dep_id: &str) -> bool {
        self.mods.installed.iter().any(|e| {
            (e.source == source && (e.project == dep_id || e.slug == dep_id))
                || (source == SourceId::Horizon && browser::horizon::mod_id(e) == Some(dep_id))
        })
    }

    /// Opens a project's page and asks its source for the rest of it.
    pub(super) fn mods_open(&mut self, project: Project) {
        self.mods_open_page(project, true);
    }

    /// Opens a project's page; `looked_up` is off for one that is only what the installed list
    /// kept, which is looked up at its source first.
    pub(super) fn mods_open_page(&mut self, project: Project, looked_up: bool) {
        self.mods_back_home = false;
        let tx = self.mods.tx.clone();
        let p = project.clone();
        let needs_review = self.mods.needs_pack_review(&p);
        let everything = self.mods.everything || self.mods.browse.filters.other_version();
        self.mods.browse.request += 1;
        let request = self.mods.browse.request;
        let instance_home = self.mods.home();
        std::thread::spawn(move || {
            let _game = (p.source == SourceId::Horizon)
                .then(|| horizon_launcher::game_shader_api::for_home(&instance_home));
            let page = PageRequest {
                request,
                looked_up,
                needs_review,
                everything,
            };
            page.load(browser::source(p.source), p, &|loaded| {
                let _ = tx.send(Event::Loaded(loaded));
            });
        });
        if looked_up {
            self.mods_opened_about(request, &project);
        }
        self.mods.browse.open = Some(Opened::new(project, request, looked_up));
    }

    /// Only an open project can offer a release beyond the ordinary target rules.
    fn mods_opened_about(&self, request: u64, project: &Project) {
        if project.source != SourceId::Horizon || project.kind != PackKind::Mod {
            return;
        }
        let (tx, id) = (self.mods.tx.clone(), project.id.clone());
        let instance = self.selected_instance().cloned();
        std::thread::spawn(move || {
            let instance = instance.unwrap_or_else(horizon_launcher::instances::selected);
            let _game = horizon_launcher::game_shader_api::for_home(&instance.home);
            let browser = horizon::fit::Browser::new(Some(&instance)).ok();
            let first = browser.as_ref().and_then(|b| b.about_opened(&id, false));
            let checking = first.as_ref().is_some_and(|a| a.checking);
            let send = |about: Option<horizon::fit::About>| {
                tx.send(Event::Loaded(Loaded::OpenedAbout(
                    request,
                    about.map(Box::new),
                )))
            };
            if let (Ok(()), Some(browser)) = (send(first), browser.filter(|_| checking)) {
                browser.prepare();
                let _ = send(browser.about_opened(&id, true));
            }
        });
    }

    /// The image of `url` at `size`: ready on disk, loading in the background, or unavailable
    /// (refused by host policy or failed). One cached longer than `images::FRESH` is shown and
    /// asked for again, with its validators.
    pub(super) fn mods_image_state(&mut self, url: &str, size: u32) -> markdown::ImageState {
        let key = (url.to_owned(), size);
        if let Some(state) = self.mods.browse.images.get(&key) {
            return state.clone();
        }
        // The launcher's data folder, shared by every instance.
        let home = backend::data_dir();
        if let Some(p) = images::cached(&home, url, size) {
            self.mods
                .browse
                .images
                .insert(key.clone(), markdown::ImageState::Ready(p.clone()));
            if images::stale(&home, url, size) {
                let _ = self.mods_image_queue().send(key);
            }
            return markdown::ImageState::Ready(p);
        }
        if images::refuse(url).is_some() {
            self.mods
                .browse
                .images
                .insert(key, markdown::ImageState::Unavailable);
            return markdown::ImageState::Unavailable;
        }
        self.mods
            .browse
            .images
            .insert(key.clone(), markdown::ImageState::Loading);
        let _ = self.mods_image_queue().send(key);
        markdown::ImageState::Loading
    }

    /// The image of `url` at `size` when it is on disk; else asks for it once. One cached longer
    /// than `images::FRESH` is shown and asked for again, with its validators.
    pub(super) fn mods_image(&mut self, url: &str, size: u32) -> Option<PathBuf> {
        match self.mods_image_state(url, size) {
            markdown::ImageState::Ready(p) => Some(p),
            markdown::ImageState::Loading | markdown::ImageState::Unavailable => None,
        }
    }

    /// The image workers' queue, started the first time an image is asked for.
    fn mods_image_queue(&mut self) -> std::sync::mpsc::Sender<(String, u32)> {
        let tx = self.mods.tx.clone();
        self.mods
            .browse
            .image_queue
            .get_or_insert_with(|| {
                let (send, receive) = std::sync::mpsc::channel::<(String, u32)>();
                let receive = std::sync::Arc::new(std::sync::Mutex::new(receive));
                let home = backend::data_dir();
                for _ in 0..IMAGE_WORKERS {
                    let (receive, tx, home) = (receive.clone(), tx.clone(), home.clone());
                    std::thread::spawn(move || loop {
                        let next = receive.lock().unwrap_or_else(|e| e.into_inner()).recv();
                        let Ok((url, size)) = next else {
                            break;
                        };
                        let path = images::fetch(&home, &url, size).ok();
                        if tx
                            .send(Event::Loaded(Loaded::Image((url, size), path)))
                            .is_err()
                        {
                            break;
                        }
                    });
                }
                send
            })
            .clone()
    }

    /// A project's icon, `side` pixels, round at `r`: its image, or its first letter on a plate until then.
    pub(super) fn mods_icon(&mut self, p: &Project, side: f32, r: f32) -> AnyElement {
        let t = self.theme;
        let path = p
            .icon
            .clone()
            .and_then(|url| self.mods_image(&url, images::ICON));
        blocks::slot(path.map(gpui::ImageSource::from), &p.title, side, r, &t).into_any_element()
    }

    /// The values the filters can take for the current kind and source, asked for once.
    fn mods_tags(&mut self) -> Option<&Tags> {
        let key = (self.mods.source(), self.mods.kind);
        if self.mods.browse.tags_asked.insert(key) {
            let tx = self.mods.tx.clone();
            std::thread::spawn(move || {
                let tags = browser::source(key.0)
                    .ok_or_else(|| "not set up".to_string())
                    .and_then(|s| s.tags(key.1));
                let _ = tx.send(Event::Loaded(Loaded::Tags(key, tags)));
            });
        }
        self.mods.browse.tags.get(&key)
    }

    /// Sets the filters and searches again.
    pub(super) fn mods_filter(&mut self, change: impl FnOnce(&mut Filters)) {
        change(&mut self.mods.browse.filters);
        self.mods_search_keeping(0, true);
    }

    /// The orders the current source can sort by, "Best match" first.
    pub(super) fn mods_sorts(&self) -> Vec<(Option<Sort>, &'static str)> {
        let own = self.mods.source() == SourceId::Horizon;
        let all: &[Sort] = if own {
            &browser::horizon::SORTS
        } else {
            &Sort::ALL
        };
        std::iter::once((None, "Best match"))
            .chain(all.iter().map(|s| (Some(*s), s.label())))
            .collect()
    }

    /// The registry's bar: only the sort, since it has no categories, loaders or versions to filter.
    pub(super) fn mods_sort_bar(&mut self, cx: &mut Context<Self>) -> Div {
        let sorts = self.mods_sorts();
        let current = self.mods.browse.filters.sort;
        div()
            .flex()
            .child(self.mods_sort_dropdown(&sorts, current, cx))
    }

    /// The "Sort by" dropdown: the chosen order on a button, the choices in a list below it.
    fn mods_sort_dropdown(
        &self,
        sorts: &[(Option<Sort>, &'static str)],
        current: Option<Sort>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        // A sort the source can't do (Follows, picked on Modrinth) reads as the default.
        let name = sorts
            .iter()
            .find(|(value, _)| *value == current)
            .or(sorts.first())
            .map_or("", |(_, label)| *label);
        let sort_trigger = keyboard(div().id("mods-sort"), &t)
            .relative()
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(theme::CONTROL_LARGE))
            .px(px(14.))
            // The button's bottom lip isn't part of its face: centre the text on the face.
            .pb(px(theme::LIP))
            .bg(t.button)
            .children(blocks::edges(t.button_bevel, t.lip, theme::LIP))
            .cursor_pointer()
            .hover(move |s| s.bg(t.raised))
            .child(
                div()
                    .font_family(theme::PIXEL)
                    .text_size(px(15.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.ink)
                    .child(trf("Sort by: {order}", &[("order", tr(name))])),
            )
            .child(blocks::icon("chevron-down", 16., t.muted))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.mods.browse.sort_menu = !this.mods.browse.sort_menu;
                cx.notify();
            }));
        let sort_trigger =
            crate::a11y::disclosure("mods-sort", sort_trigger, self.mods.browse.sort_menu)
                .a11y_name(tr("Sort"));
        let mut wrap = div().relative().flex_none().child(sort_trigger);
        if self.mods.browse.sort_menu {
            let mut menu = div()
                .id("mods-sort-menu")
                .absolute()
                .top(px(theme::CONTROL_LARGE + 4.))
                .left_0()
                .w(px(220.))
                .p(px(6.))
                .bg(t.surface)
                .flex()
                .flex_col()
                .occlude();
            for &(value, label) in sorts {
                menu = menu.child(
                    div()
                        .id(SharedString::from(format!("mods-sort-pick-{label}")))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .h(px(30.))
                        .px(px(10.))
                        .rounded(px(theme::RADIUS))
                        .cursor_pointer()
                        .hover(move |s| s.bg(t.plate_soft))
                        .child(text(theme::LABEL).text_color(t.ink).child(tr(label)))
                        .when(
                            value == current
                                || (current.is_some()
                                    && value.is_none()
                                    && !sorts.iter().any(|(v, _)| *v == current)),
                            |d| d.child(div().size(px(6.)).bg(t.accent)),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.mods.browse.sort_menu = false;
                            this.mods_filter(|f| f.sort = value);
                            cx.notify();
                        })),
                );
            }
            wrap = wrap.child(gpui::deferred(menu).with_priority(1));
        }
        wrap
    }

    /// The Blocks filter bar. Horizon's registry has its own sort control.
    pub(super) fn mods_filters(&mut self, cx: &mut Context<Self>) -> Div {
        let sort = (self.mods.source() != SourceId::Horizon).then(|| {
            self.mods_sort_dropdown(&self.mods_sorts(), self.mods.browse.filters.sort, cx)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .children(sort)
                    .child(self.mods_filters_trigger(cx)),
            )
            .children(self.mods_filters_body(cx))
    }

    pub(super) fn mods_filters_trigger(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = self.theme;
        let active = self.mods.browse.filters.picked();
        let shown = self.mods.browse.show_filters;
        let toggle = if t.glass {
            let icon = div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(20.));
            let icon = if active == 0 {
                icon.child(ui::icon("sliders-horizontal", 16., white(ink::NOTE)))
            } else {
                icon.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .min_w(px(20.))
                        .h(px(20.))
                        .rounded_full()
                        .bg(white(fill::ACTIVE))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(active.to_string()),
                )
            };
            ui::disclosure(
                "mods-filters",
                ui::FIELD_HEIGHT,
                shown,
                tr("Filters").into(),
                &t,
            )
            .child(icon.relative())
            .child(div().relative().child(tr("Filters")))
        } else {
            button(
                "mods-filters",
                if active > 0 {
                    trf("Filters ({count})", &[("count", &active.to_string())])
                } else {
                    tr("Filters").to_string()
                },
                if shown { Kind::Secondary } else { Kind::Ghost },
                &t,
            )
            .aria_expanded(shown)
        };
        toggle.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.mods.browse.show_filters = !this.mods.browse.show_filters;
            cx.notify();
        }))
    }

    /// The open drawer, or the removable chips for picked filters when closed.
    pub(super) fn mods_filters_body(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let f = &self.mods.browse.filters;
        let active = f.picked();
        if !self.mods.browse.show_filters {
            return (active > 0).then(|| self.mods_picked_filters(f, cx));
        }
        let f = f.clone();
        let kind = self.mods.kind;
        let sections = FilterSections::for_browse(
            self.mods.source(),
            kind,
            self.mods.java_for(kind).is_some(),
            self.mods.everything,
        );
        let Some(tags) = self.mods_tags().cloned() else {
            return Some(caps(tr("Loading filters")).text_color(t.muted));
        };
        // A chip: on or off, one value of a filter.
        let chip = |id: String, label: String, on: bool| {
            button(
                id,
                label,
                if on { Kind::Secondary } else { Kind::Ghost },
                &t,
            )
        };
        let row = |title: &'static str| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(4.))
                .child(caps(title).text_color(t.muted).w(px(120.)))
        };
        let mut loaders = row(tr("Loader"));
        for l in &tags.loaders {
            let on = f.loader.as_deref() == Some(l.as_str());
            let value = l.clone();
            loaders = loaders.child(
                chip(
                    format!("mods-loader-{l}"),
                    details::loader_label(l).into(),
                    on,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_filter(|f| f.loader = (!on).then(|| value.clone()));
                    cx.notify();
                })),
            );
        }
        let mut versions = row(tr("Game version"));
        if let Some(grass) = self.grass_mark(20.) {
            versions = versions.child(img(grass).size(px(20.)).flex_none());
        }
        for v in tags.game_versions.iter().take(12) {
            let on = f.game_version.as_deref() == Some(v.as_str());
            let value = v.clone();
            versions = versions.child(chip(format!("mods-version-{v}"), v.clone(), on).on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_filter(|f| f.game_version = (!on).then(|| value.clone()));
                    cx.notify();
                }),
            ));
        }
        let mut environment = row(tr("Environment"));
        for e in Environment::ALL {
            let on = f.environment == Some(e);
            environment = environment.child(
                chip(format!("mods-env-{}", e.label()), e.label().into(), on).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mods_filter(|f| f.environment = (!on).then_some(e));
                        cx.notify();
                    }),
                ),
            );
        }
        let grouped = sections.group_categories;
        let mut category_rows = Vec::new();
        for group in tags
            .categories
            .chunk_by(|a, b| !grouped || a.header == b.header)
        {
            let title = match group[0].header.as_str() {
                "features" if grouped => tr("Features"),
                "resolutions" if grouped => tr("Resolutions"),
                "performance impact" if grouped => tr("Performance"),
                "categories" if grouped && kind == PackKind::Shader => tr("Style"),
                _ => tr("Categories"),
            };
            let mut categories = div().flex().flex_wrap().gap(px(4.));
            for c in group
                .iter()
                .filter(|c| !(sections.hide_modded && c.name == "modded"))
            {
                let on = f.categories.contains(&c.name);
                let value = c.name.clone();
                categories = categories.child(
                    chip(format!("mods-cat-{}", c.name), category_name(&c.name), on).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let v = value.clone();
                            this.mods_filter(|f| {
                                if on {
                                    f.categories.retain(|x| *x != v);
                                } else {
                                    f.categories.push(v);
                                }
                            });
                            cx.notify();
                        }),
                    ),
                );
            }
            category_rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(caps(title).text_color(t.muted).w(px(120.)).flex_none())
                    .child(categories.flex_1().min_w_0()),
            );
        }
        let _ = CATEGORY_NAMES;
        let mut tag_row = row(tr("Tags"));
        for tag in &tags.tags {
            let on = f.tags.contains(tag);
            let value = tag.clone();
            tag_row = tag_row.child(chip(format!("mods-tag-{tag}"), tag_name(tag), on).on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    let v = value.clone();
                    this.mods_filter(|f| {
                        if !f.tags.contains(&v) {
                            f.tags.push(v);
                        } else {
                            f.tags.retain(|x| *x != v);
                        }
                    });
                    cx.notify();
                }),
            ));
        }
        let clear = button("mods-clear", "Clear filters", Kind::Ghost, &t).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.mods_filter(Filters::clear_picked);
                cx.notify();
            },
        ));
        let mut bar = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .children((sections.loader && !tags.loaders.is_empty()).then_some(loaders))
            .children(sections.game_version.then_some(versions))
            .children(sections.environment.then_some(environment))
            .children(category_rows)
            .children((sections.tags && !tags.tags.is_empty()).then_some(tag_row));
        if active > 0 {
            bar = bar.child(div().flex().child(clear));
        }
        Some(bar)
    }

    /// What the filters pick, each a chip with a cross that removes it, then Clear filters.
    fn mods_picked_filters(&self, f: &Filters, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        type Remove = Rc<dyn Fn(&mut Filters)>;
        let mut picked: Vec<(String, String, Remove)> = Vec::new();
        for c in &f.categories {
            let v = c.clone();
            picked.push((
                format!("cat-{c}"),
                category_name(c),
                Rc::new(move |f| f.categories.retain(|x| *x != v)),
            ));
        }
        for tag in &f.tags {
            let v = tag.clone();
            picked.push((
                format!("tag-{tag}"),
                tag_name(tag),
                Rc::new(move |f| f.tags.retain(|x| *x != v)),
            ));
        }
        if let Some(l) = &f.loader {
            picked.push((
                "loader".into(),
                details::loader_label(l).into(),
                Rc::new(|f| f.loader = None),
            ));
        }
        if let Some(v) = &f.game_version {
            picked.push((
                "version".into(),
                v.clone(),
                Rc::new(|f| f.game_version = None),
            ));
        }
        if let Some(e) = f.environment {
            picked.push((
                "env".into(),
                e.label().into(),
                Rc::new(|f| f.environment = None),
            ));
        }
        let mut row = div().flex().flex_wrap().items_center().gap(px(6.));
        for (id, label, remove) in picked {
            let cross = if t.glass {
                crate::glass_ui::icon("cancel-01", 14., t.ink_soft)
            } else {
                blocks::icon("close", 14., t.ink_soft)
            };
            row = row.child(
                button(format!("mods-picked-{id}"), label, Kind::Secondary, &t)
                    .gap(px(6.))
                    .child(cross)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let remove = remove.clone();
                        this.mods_filter(move |f| remove(f));
                        cx.notify();
                    })),
            );
        }
        row.child(
            button("mods-picked-clear", "Clear filters", Kind::Ghost, &t).on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.mods_filter(Filters::clear_picked);
                    cx.notify();
                },
            )),
        )
    }

    /// The open project's page.
    pub(super) fn mods_project_page(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let o = self.mods.browse.open.as_ref()?;
        let p = o.project.clone();
        let tab = o.tab;
        let shot = o.shot;
        let review = o.pack_review.as_ref();
        let review_pending = self.mods.needs_pack_review(&p) && review.is_none();
        let review_failed = matches!(review, Some(Err(_)));
        let support = match review {
            Some(Ok(review)) => review.support.clone(),
            Some(Err(error)) => Support::No(trf(
                "Could not check this version's dependencies: {error}",
                &[("error", error)],
            )),
            None => self.mods.support(&p),
        };
        // Nothing is said of how it runs until its source answered, nor when that failed.
        let unknown = !o.looked_up && review.is_none();
        let lookup_failed = !o.looked_up && matches!(o.details, Some(Err(_)));
        let color = match support {
            _ if unknown => t.muted,
            Support::Works => t.success,
            Support::Partial(_) => t.warn,
            Support::No(_) => t.muted,
        };
        let back_home = self.mods_back_to_home();
        let back = button(
            "mods-back",
            if back_home {
                format!("← {}", tr("Installed mods"))
            } else {
                format!("← {}", tr("Back to results"))
            },
            Kind::Secondary,
            &t,
        )
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.mods_close_project();
            cx.notify();
        }));
        let details = o.details.clone();
        let versions = o.versions.clone();
        let version_list = o.version_list.clone();
        let mut meta = vec![trf(
            "{count} downloads",
            &[("count", &thousands(p.downloads))],
        )];
        if let Some(Ok(d)) = &details {
            // A registry project has no followers: its source repository's stars stand beside its
            // rating instead, as a star and a number (`mods_page::stars`).
            if p.source != SourceId::Horizon {
                meta.push(trf(
                    "{count} followers",
                    &[("count", &thousands(d.followers))],
                ));
            }
            if let Some(day) = d.updated.get(..10) {
                meta.push(trf("updated {date}", &[("date", day)]));
            }
        }
        if !p.license.is_empty() {
            meta.push(p.license.clone());
        }
        if let Some(source) = p.source.shown_for(&p.id) {
            meta.push(trf("from {source}", &[("source", source)]));
        }
        let authors = match &details {
            Some(Ok(d)) if !d.authors.is_empty() => d.authors.join(", "),
            _ => p.author.clone(),
        };
        // The project's categories, as its source lists them.
        let categories = match &details {
            Some(Ok(d)) if !d.categories.is_empty() => Some(
                div().flex().flex_wrap().gap(px(6.)).children(
                    d.categories
                        .iter()
                        .map(|c| blocks::badge(category_name(c), t.muted, &t)),
                ),
            ),
            _ => None,
        };
        let icon = self.mods_icon(&p, 72., 0.);
        let busy = self.mods.busy.as_ref().map(|b| b.0.clone());
        let installed = self.mods.entry(&p).is_some();
        let checking = unknown || review_pending || self.mods.checking(&p);
        let verdict = (!lookup_failed || review_failed).then(|| {
            caps(if checking {
                tr("Checking")
            } else {
                self.mods
                    .fit_label(&p)
                    .unwrap_or_else(|| tr(support.label()))
            })
            .flex_none()
            .text_color(color)
        });
        let mut action = div().flex().items_center().gap(px(8.)).children(verdict);
        if busy.as_deref() == Some(p.id.as_str()) {
            action = action.child(caps(tr("Installing")).text_color(t.accent));
        } else if installed {
            action = action.child(caps(tr("Installed")).text_color(t.muted));
        } else if support.installable() && !checking {
            let label = if p.kind == PackKind::Modpack {
                "Import"
            } else {
                "Install"
            };
            let mut install = button("mods-page-install", label, Kind::Primary, &t);
            if busy.is_some() {
                install = disabled(install);
            } else {
                let p = p.clone();
                install = install.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_install(crate::mods_page::InstallRequest::Browse(Box::new(
                        p.clone(),
                    )));
                    cx.notify();
                }));
            }
            action = action.child(install);
        }
        let head = div()
            .flex()
            .items_center()
            .gap(px(20.))
            .child(icon)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(text(theme::TITLE).text_color(t.ink).child(p.title.clone()))
                    .child(
                        text(theme::UI)
                            .text_color(t.muted)
                            .child(if authors.is_empty() {
                                p.summary.clone()
                            } else {
                                format!(
                                    "{} · {}",
                                    trf("by {author}", &[("author", &authors)]),
                                    p.summary
                                )
                            }),
                    )
                    .child(
                        text(theme::CAPTION)
                            .text_color(t.muted)
                            .child(meta.join(" · ")),
                    )
                    .children(categories),
            )
            .child(action);
        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(div().flex().child(back))
            .child(head);
        // Registry projects are rated on the site, signed in with GitHub (one rating per account),
        // and starred on their source repository, which the player does there themselves.
        if p.source == SourceId::Horizon {
            let url = browser::horizon::rate_url(&p.id);
            let repo = match &details {
                Some(Ok(d)) => d.github.as_ref().map(|g| g.url.clone()),
                _ => None,
            };
            page = page.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .children(super::mods_page::stars(&p.id, &t).map(|s| text(theme::UI).child(s)))
                    .child(
                        button("mods-rate", "Sign in with GitHub to rate", Kind::Ghost, &t)
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    )
                    .children(repo.map(|repo| {
                        button("mods-star", "Star on GitHub", Kind::Ghost, &t)
                            .on_click(move |_, _, cx| cx.open_url(&repo))
                    })),
            );
        }
        if let Some(why) = support.reason().filter(|_| !unknown) {
            page = page.child(
                text(theme::UI)
                    .text_color(t.ink_soft)
                    .child(why.to_string()),
            );
        }
        if review_failed {
            let project = p.clone();
            page = page.child(
                button(
                    "mods-retry-pack-check",
                    tr("Try again"),
                    Kind::Secondary,
                    &t,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.mods_reopen(project.clone());
                    cx.notify();
                })),
            );
        }
        if let Some(Checking::Done(c)) = self.mods.checks.get(&(p.source, p.id.clone())) {
            let lines = |title: &str, list: &[String]| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(caps(tr(title)).text_color(t.muted))
                    .children(
                        list.iter()
                            .map(|l| text(theme::CAPTION).text_color(t.ink_soft).child(l.clone())),
                    )
            };
            let mut what = div().flex().gap(px(32.));
            if !c.ports.is_empty() {
                what = what.child(lines("Ports", &c.ports));
            }
            if !c.skipped.is_empty() {
                what = what.child(lines("Doesn't port", &c.skipped));
            }
            page = page.child(what);
        }
        if let Some(Ok(d)) = &details {
            // For Java instances, prefer the dependencies of the version the instance will
            // actually install once versions have loaded, enriching names from `d.dependencies`.
            let java_deps: Vec<Dependency>;
            let effective_deps = if let Some(about) = self.mods.about(&p) {
                about.dependencies.as_slice()
            } else if let (Some(target), Some(Ok(list))) =
                (self.mods.java.as_ref(), versions.as_ref())
            {
                let raw: Vec<browser::Version> = list.iter().map(|v| v.version.clone()).collect();
                if let Some(picked) = target.pick(p.kind, &raw) {
                    java_deps = picked
                        .dependencies
                        .iter()
                        .map(|dep| {
                            let mut dep = dep.clone();
                            if dep.name.is_none() {
                                dep.name = d
                                    .dependencies
                                    .iter()
                                    .find(|known| known.id == dep.id)
                                    .and_then(|known| known.name.clone());
                            }
                            dep
                        })
                        .collect();
                    &java_deps[..]
                } else {
                    &d.dependencies[..]
                }
            } else {
                &d.dependencies[..]
            };
            if !effective_deps.is_empty() && (p.source != SourceId::Horizon || tab != Tab::Versions)
            {
                page = page.child(self.mods_dependencies_section(
                    p.source,
                    effective_deps,
                    !installed && support.installable(),
                    None,
                    cx,
                ));
            }
            let mut links = div().flex().flex_wrap().gap(px(8.));
            let page_url = p.page.clone();
            if !page_url.is_empty() {
                links = links.child(
                    button(
                        "mods-link-page",
                        trf("{source} page", &[("source", p.source.label())]),
                        Kind::Ghost,
                        &t,
                    )
                    .on_click(move |_, _, cx| cx.open_url(&page_url)),
                );
            }
            for (i, l) in d.links.iter().enumerate() {
                let url = l.url.clone();
                links = links.child(
                    button(format!("mods-link-{i}"), l.label.clone(), Kind::Ghost, &t)
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                );
            }
            page = page.child(links);
        }
        if p.source == SourceId::Horizon {
            let companions = browser::horizon::companion_projects(&p.id);
            if !companions.is_empty() {
                let mut section = div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(caps(tr("Components")).text_color(t.muted));
                for c in &companions {
                    let mut row = div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().child(text(theme::UI).child(c.title.clone())));
                    if self.mods.entry(c).is_some() {
                        row = row.child(caps(tr("Installed")).text_color(t.muted));
                    } else if self.mods.support(c).installable() {
                        let mut install = button(
                            format!("mods-companion-install-{}", c.id),
                            "Install",
                            Kind::Secondary,
                            &t,
                        );
                        if self.mods.busy.is_some() {
                            install = disabled(install);
                        } else {
                            let known = c.clone();
                            install = install.on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.mods_install(crate::mods_page::InstallRequest::Companion(
                                        Box::new(known.clone()),
                                    ));
                                    cx.notify();
                                },
                            ));
                        }
                        row = row.child(install);
                    } else if let Some(why) = &c.blocked {
                        row =
                            row.child(text(theme::CAPTION).text_color(t.muted).child(why.clone()));
                    }
                    section = section.child(row);
                }
                page = page.child(section);
            } else if let Some(primary) = browser::horizon::companion_primary(&p.id) {
                page = page.child(
                    text(theme::UI)
                        .text_color(t.ink_soft)
                        .child(trf("Part of {title}", &[("title", &primary.title)])),
                );
            }
        }
        let this = cx.entity().downgrade();
        // No Gallery tab for a project without images.
        let no_gallery = matches!(&details, Some(Ok(d)) if d.gallery.is_empty());
        let tabs: Vec<(Tab, &str)> = TABS
            .into_iter()
            .filter(|(tab, _)| !(no_gallery && *tab == Tab::Gallery))
            .collect();
        page = page.child(div().flex().child(segments("mods-tab", &tabs, tab, &t, {
            move |value, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(o) = &mut this.mods.browse.open {
                        o.tab = value;
                    }
                    cx.notify();
                });
            }
        })));
        let body = match tab {
            Tab::Description => match &details {
                None => centered(tr("Loading…"), &t),
                Some(Err(e)) => notice(e.clone(), &t),
                Some(Ok(d)) => div()
                    .max_w(px(760.))
                    .child(markdown::render(&d.body, &t, |url| {
                        self.mods_image_state(url, images::GALLERY)
                    })),
            },
            Tab::Gallery => match &details {
                None => centered(tr("Loading…"), &t),
                Some(Err(e)) => notice(e.clone(), &t),
                Some(Ok(d)) if d.gallery.is_empty() => centered(tr("No gallery images."), &t),
                Some(Ok(d)) => self.mods_gallery(&d.gallery, shot, cx),
            },
            Tab::Versions => {
                let about = self.mods.about(&p);
                match &versions {
                    None => centered(tr("Loading…"), &t),
                    Some(Err(e)) => notice(e.clone(), &t),
                    Some(Ok(list)) => version_list.column(
                        &self.content_scroll.handle,
                        list.len().min(browser::horizon::fit::VISIBLE_VERSIONS),
                        8.,
                        |_| false,
                        |i| {
                            let v = &list[i].version;
                            let file = v.file();
                            let mut detail = vec![
                                v.published.get(..10).unwrap_or_default().to_string(),
                                v.loaders.join(", "),
                            ];
                            let games: Vec<&str> = v
                                .game_versions
                                .iter()
                                .rev()
                                .take(4)
                                .map(String::as_str)
                                .collect();
                            detail.push(games.join(", "));
                            if let Some(f) = file {
                                detail.push(format!("{} · {:.1} MB", f.name, f.size as f64 / 1e6));
                            }
                            let report = about.and_then(|a| a.report(v));
                            let row = if let Some(report) = report.filter(|_| v.blocked.is_none()) {
                                detail.insert(0, report.target.clone());
                                let title = format!("{} {}", p.title, v.number);
                                let report = report.clone();
                                let row = index_row(
                                    i + 1,
                                    v.number.clone(),
                                    Some(detail.join(" · ").into_any_element()),
                                    Some(
                                        caps(report.verdict.label())
                                            .text_color(t.muted)
                                            .into_any_element(),
                                    ),
                                    &t,
                                );
                                keyboard(div().id(("mods-release-fit", i)), &t)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.surface))
                                    .child(row)
                                    .on_click(move |_, window, cx| {
                                        drop(window.prompt(
                                            gpui::PromptLevel::Info,
                                            &title,
                                            Some(&report.details()),
                                            &[tr("Close")],
                                            cx,
                                        ));
                                    })
                                    .into_any_element()
                            } else {
                                index_row(
                                    i + 1,
                                    v.number.clone(),
                                    Some(detail.join(" · ").into_any_element()),
                                    list[i].verdict.as_ref().map(|verdict| {
                                        caps(tr(verdict.label()))
                                            .text_color(t.muted)
                                            .into_any_element()
                                    }),
                                    &t,
                                )
                                .into_any_element()
                            };
                            if p.source != SourceId::Horizon {
                                return row;
                            }
                            let install_earlier = about
                                .and_then(|about| about.earlier_offer(v))
                                .filter(|_| v.blocked.is_none() && self.mods.java.is_none())
                                .map(|offer| {
                                    let install = button(
                                        format!("mods-install-earlier-{i}"),
                                        tr("Install"),
                                        Kind::Secondary,
                                        &t,
                                    );
                                    if busy.is_some() {
                                        return disabled(install);
                                    }
                                    let project = Box::new(p.clone());
                                    let offer = Box::new(offer.clone());
                                    install.on_click(cx.listener(
                                        move |this, _: &ClickEvent, _, cx| {
                                            this.mods_install(
                                                crate::mods_page::InstallRequest::Earlier(
                                                    project.clone(),
                                                    offer.clone(),
                                                ),
                                            );
                                            cx.notify();
                                        },
                                    ))
                                });
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(div().flex_1().child(row))
                                        .children(install_earlier),
                                )
                                .children(v.blocked.as_ref().map(|why| {
                                    text(theme::UI).text_color(t.danger).child(why.clone())
                                }))
                                .children((!v.dependencies.is_empty()).then(|| {
                                    self.mods_dependencies_section(
                                        p.source,
                                        &v.dependencies,
                                        false,
                                        Some(i),
                                        cx,
                                    )
                                }))
                                .into_any_element()
                        },
                    ),
                }
            }
        };
        Some(page.child(body))
    }

    /// Dependencies section for the full project page, grouped by Required / Optional / Incompatible.
    fn mods_dependencies_section(
        &self,
        source: SourceId,
        deps: &[Dependency],
        can_install: bool,
        release: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = self.theme;
        let groups = [
            (DependencyKind::Required, t.accent),
            (DependencyKind::Optional, t.muted),
            (DependencyKind::Incompatible, t.danger),
        ];
        let has_uninstalled_required = can_install
            && deps.iter().any(|d| {
                d.kind == DependencyKind::Required && !self.dependency_is_installed(source, &d.id)
            });
        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(caps(tr("Dependencies")).text_color(t.muted));
        if has_uninstalled_required {
            section = section.child(
                text(theme::CAPTION)
                    .text_color(t.ink_soft)
                    .child(tr("Required dependencies are installed automatically.")),
            );
        }
        let mut list = div().flex().flex_wrap().gap(px(8.));
        for (kind, color) in groups {
            for dep in deps.iter().filter(|d| d.kind == kind) {
                let is_installed = self.dependency_is_installed(source, &dep.id);
                let label = dep.name.as_deref().unwrap_or(&dep.id).to_owned();
                let mut chip = plate(&t)
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(6.))
                    .child(text(theme::LABEL).text_color(t.ink).child(label))
                    .children(dep.version_req.as_ref().map(|ver| {
                        text(theme::CAPTION)
                            .font_family(theme::MONO)
                            .text_color(t.muted)
                            .child(ver.clone())
                    }))
                    .child(blocks::badge(kind.label(), color, &t));
                if is_installed {
                    let (status_label, status_color) = if kind == DependencyKind::Incompatible {
                        (tr("Installed (conflict)"), t.danger)
                    } else {
                        (tr("Installed"), t.success)
                    };
                    chip = chip.child(blocks::badge(status_label, status_color, &t));
                }
                if source == SourceId::Horizon && dep.name.is_some() {
                    let id = dep.id.clone();
                    let dep_id = SharedString::from(format!("mods-dep-{release:?}-{id}"));
                    list = list.child(
                        keyboard(chip.id(dep_id), &t)
                            .cursor_pointer()
                            .hover(|s| s.border_color(t.accent))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                if let Some(provider) = browser::horizon::known_project(&id) {
                                    this.check_opened(&provider);
                                    this.mods_open(provider);
                                    cx.notify();
                                }
                            })),
                    );
                } else {
                    list = list.child(chip);
                }
            }
        }
        section.child(list)
    }
}

impl Launcher {
    /// A gallery: image `shot` large, the previous and next ones a click away, and every image
    /// as a strip of thumbnails that picks the large one.
    fn mods_gallery(&mut self, gallery: &[Image], shot: usize, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let count = gallery.len();
        let shot = shot.min(count.saturating_sub(1));
        let pick = |to: usize| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                if let Some(o) = &mut this.mods.browse.open {
                    o.shot = to;
                }
                cx.notify();
            })
        };
        let image = |this: &mut Self, url: &str, w: f32, h: f32, r: f32| match this
            .mods_image(url, images::GALLERY)
        {
            Some(path) => img(path)
                .w(px(w))
                .h(px(h))
                .object_fit(gpui::ObjectFit::Contain)
                .rounded(px(r))
                .into_any_element(),
            None => plate(&t).w(px(w)).h(px(h)).into_any_element(),
        };
        let current = &gallery[shot];
        // The plate's own.
        let corners = if glass_ui::on() {
            crate::glass::SECTION_RADIUS
        } else {
            0.
        };
        let large = image(self, &current.url, 760., 428., corners);
        let step = |id: &'static str, back: bool, to: usize| {
            let el = keyboard(
                div()
                    .id(id)
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(32.))
                    .cursor_pointer()
                    .child(
                        blocks::icon("chevron-right", 16., t.ink_soft).with_transformation(
                            gpui::Transformation::rotate(gpui::radians(if back {
                                std::f32::consts::PI
                            } else {
                                0.
                            })),
                        ),
                    )
                    .on_click(pick(to)),
                &t,
            );
            crate::a11y::control(
                id,
                el,
                gpui::Role::Button,
                if back {
                    tr("Previous screenshot")
                } else {
                    tr("Next screenshot")
                },
            )
        };
        let mut out = div().flex().flex_col().gap(px(10.)).max_w(px(760.)).child(
            plate(&t)
                .id("mods-shot")
                .cut_straight()
                .cursor_pointer()
                .child(large)
                .on_click(pick((shot + 1) % count)),
        );
        if !current.title.is_empty() {
            out = out.child(
                text(theme::CAPTION)
                    .text_color(t.ink_soft)
                    .child(current.title.clone()),
            );
        }
        if count < 2 {
            return out;
        }
        let mut strip = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(step("mods-shot-back", true, (shot + count - 1) % count));
        for (i, g) in gallery.iter().enumerate() {
            let thumb = image(self, &g.url, 120., 68., 0.);
            strip = strip.child(
                div()
                    .id(SharedString::from(format!("mods-shot-{i}")))
                    .flex_none()
                    .overflow_hidden()
                    .cursor_pointer()
                    .when(i != shot, |d| d.opacity(0.5).hover(|s| s.opacity(0.8)))
                    .child(thumb)
                    .on_click(pick(i)),
            );
        }
        strip = strip
            .child(step("mods-shot-next", false, (shot + 1) % count))
            .child(
                text(theme::CAPTION)
                    .text_color(t.muted)
                    .child(format!("{} / {count}", shot + 1)),
            );
        out.child(strip)
    }
}

impl Opened {
    fn new(project: Project, request: u64, looked_up: bool) -> Self {
        Self {
            project,
            about: None,
            looked_up,
            request,
            tab: Tab::Description,
            details: None,
            versions: None,
            pack_review: None,
            version_list: cull::Cull::default(),
            checked_versions: HashMap::new(),
            shot: 0,
        }
    }

    /// A check can finish before or after the version request; retain either event order.
    fn apply_checks(&mut self) {
        let Some(Ok(versions)) = &mut self.versions else {
            return;
        };
        for row in Arc::make_mut(versions) {
            if let Some(verdict) = self.checked_versions.get(&row.version.id) {
                row.verdict = Some(*verdict);
            }
        }
    }
}

#[cfg(test)]
mod tests;
