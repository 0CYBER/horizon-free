//! Horizon's own registry (docs/modding/src/reference/registry-index.md): mods, modpacks and resource packs made for
//! Horizon, reviewed as pull requests in horizon-rust/horizon-mods. One file lists them all,
//! `index.json`; every download is checked against it before it reaches the game folder
//! (`horizon_platform::mod_package::index::check_file`: size, SHA-256, the author's signature, the file's own
//! manifest), and files the index says were taken down are refused and turned off. The index itself is the one
//! Horizon's signed registry list pins ([`list`]).
use super::{
    details::{Dependency, DependencyKind, Details, GitHub, Link},
    download, installed, java, FileRef, Kind, Project, Query, SearchPage, Source, SourceId,
    Version, GAME,
};
use crate::i18n::{tr, trf};
use horizon_platform::mod_package::index::{self, Index, Trust};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) mod wanted;
pub mod wasm;

/// The registry's pages on the website, `<SITE>/<id>`.
pub(super) const SITE: &str = "https://playhorizon.dev/mods";
/// The report form of a project.
const REPORT: &str = "https://github.com/horizon-rust/horizon-mods/issues/new?template=report.yml";
/// The loader name the browser gives registry versions, so `support` and `pick` know them.
pub const LOADER: &str = "horizon";
/// How long the registry list (or a test registry's index) is used before it is fetched again.
pub const FRESH: Duration = Duration::from_secs(600);
/// Larger than any ratings file should be.
const MAX_RATINGS: u64 = 16 << 20;
/// Where games from before the signed registry list read the index: written for them, never read.
const CACHE: &str = "mod-browser/horizon-index.json";
/// Players' ratings of every project (the registry service, crates/horizon-mod-registry).
const RATINGS_URL: &str = "https://playhorizon.dev/api/mods/ratings";
/// Where a player rates a project: the site's GitHub sign-in, which comes back to its page.
/// The launcher has no GitHub account of its own.
const RATE: &str = "https://playhorizon.dev/api/mods/auth/login?back=/mods/";

/// `HORIZON_MOD_INDEX` (a file or an `https://` address, for a test registry); None for
/// Horizon's registry.
fn location() -> Option<String> {
    std::env::var("HORIZON_MOD_INDEX")
        .ok()
        .filter(|v| !v.is_empty())
}

/// True when the index is a local file: its files may then be local too (`file://`), for
/// trying a registry out before it is published.
pub fn local() -> bool {
    location().is_some_and(|at| !at.starts_with("https://"))
}

/// Where an operation's registry files may come from besides the fixed hosts: `file://` paths for a local test
/// registry, and the bases of the registry list verified when it started.
#[derive(Clone, Debug, Default)]
pub(super) struct Files {
    local: bool,
    list: Option<list::Verified>,
}

impl Files {
    pub(super) const LOCAL: Files = Files {
        local: true,
        list: None,
    };
}

/// The index an operation uses, the files it allows, and when it was read.
#[derive(Clone)]
pub(super) struct Loaded {
    pub(super) index: Arc<Index>,
    pub(super) files: Files,
    at: Instant,
}

static LOADED: Mutex<Option<Loaded>> = Mutex::new(None);

/// The index read last in this run, without asking the network: for what must not wait.
pub fn known_index() -> Option<Arc<Index>> {
    known_index_in(&LOADED)
}

fn known_index_in(slot: &Mutex<Option<Loaded>>) -> Option<Arc<Index>> {
    slot.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|l| l.index.clone())
}

/// Whether `url` is an icon or screenshot the index read last names under a base of the registry list it was
/// verified by: such an image may come from that base.
pub fn listed_image(url: &str) -> bool {
    listed_image_in(&LOADED, url)
}

fn listed_image_in(slot: &Mutex<Option<Loaded>>, url: &str) -> bool {
    slot.lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|l| names_image(l, url))
}

fn names_image(l: &Loaded, url: &str) -> bool {
    l.files.list.as_ref().is_some_and(|v| v.allows(url))
        && l.index
            .projects
            .iter()
            .any(|p| p.icon.as_deref() == Some(url) || p.screenshots.iter().any(|s| s == url))
}

/// Whether the registry's project `id` is a native mod, by the index already read (never the
/// network); false when none was read.
pub fn is_native_mod(id: &str) -> bool {
    known_index()
        .and_then(|index| Some(index.project(id)?.kind == index::Kind::NativeMod))
        .unwrap_or(false)
}

/// How many of the registry's projects this Horizon left out because none of their versions
/// passes the index's rules (mods published for the earlier mod system), by the index already
/// read (never the network): None when no index was read.
pub fn projects_left_out() -> Option<usize> {
    known_index().map(|index| mods_left_out(&index))
}

fn mods_left_out(index: &Index) -> usize {
    // With those listed whose versions for this game all are (`Blocked::EarlierSystem`), which
    // the list hides too.
    let mut ids: Vec<&str> = index
        .left_out
        .iter()
        .filter(|l| l.version.is_none() && index.project(&l.id).is_none())
        .map(|l| l.id.as_str())
        .chain(
            index
                .projects
                .iter()
                // Checking shader compatibility resolves the game and can read every native
                // archive. This count is drawn every frame and only describes mods.
                .filter(|p| kind_of(&p.kind) == Some(Kind::Mod))
                .filter(|p| matches!(blocked(index, p), Some(Blocked::EarlierSystem)))
                .map(|p| p.id.as_str()),
        )
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids.len()
}

/// The GitHub stars of the registry's project `id`, by the index already read (never the
/// network): None when it has none, when its source isn't a GitHub repository, or when no index
/// was read.
pub fn github_stars(id: &str) -> Option<u64> {
    let index = known_index()?;
    let p = index.project(id)?;
    (p.stars > 0 && github_repo(&p.source).is_some()).then_some(p.stars)
}

/// The index: the one the verified registry list pins (kept in the game folder, else fetched), or a test
/// registry's.
pub fn index() -> Result<Arc<Index>, String> {
    Ok(loaded()?.index)
}

/// The index for an operation starting now, and the files it allows. The registry list is read from the local
/// snapshot every time (the network only every ten minutes), and the index parsed last is used again only while it
/// is the one that list pins.
pub(super) fn loaded() -> Result<Loaded, String> {
    let Some(at) = location() else {
        let home = crate::backend::game_home();
        return from_list(&LOADED, list::current(&home), |list| {
            list::text(&home, list, &list::get, &list::now)
        });
    };
    if let Some(l) = LOADED.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if l.files.list.is_none() && l.at.elapsed() < FRESH {
            return Ok(l.clone());
        }
    }
    let files = match local() {
        true => Files::LOCAL,
        false => Files::default(),
    };
    let loaded = Loaded {
        index: Arc::new(fetch_index(&at)?),
        files,
        at: Instant::now(),
    };
    *LOADED.lock().unwrap_or_else(|e| e.into_inner()) = Some(loaded.clone());
    Ok(loaded)
}

/// [`loaded`] by `list` into `slot`: the slot's index when that list pinned it too, else `text`'s. With no verified
/// list, or no index for it, nothing, and the slot is emptied.
pub(super) fn from_list(
    slot: &Mutex<Option<Loaded>>,
    list: Result<list::Verified, String>,
    text: impl FnOnce(&list::Verified) -> Result<String, String>,
) -> Result<Loaded, String> {
    if let Ok(list) = &list {
        if let Some(l) = slot.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            if l.files.list.as_ref() == Some(list) {
                return Ok(l.clone());
            }
        }
    }
    let loaded = list.and_then(|list| {
        Ok(Loaded {
            index: Arc::new(Index::parse_for_browser(&text(&list)?, false)?),
            files: Files {
                local: false,
                list: Some(list),
            },
            at: Instant::now(),
        })
    });
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = loaded.as_ref().ok().cloned();
    loaded
}

/// A test registry's index, at `at`.
fn fetch_index(at: &str) -> Result<Index, String> {
    let text = if at.starts_with("https://") {
        let response = download::agent(at).get(at).call().map_err(|e| match e {
            ureq::Error::Status(code, _) => format!("The mod registry answered {code}."),
            ureq::Error::Transport(t) => format!("The mod registry can't be reached: {t}"),
        })?;
        index::read_index_text(response.into_reader())?
    } else {
        let file = fs::File::open(at).map_err(|e| format!("{at}: {e}"))?;
        index::read_index_text(file).map_err(|e| format!("{at}: {e}"))?
    };
    Index::parse_for_browser(&text, local())
}

/// A project's ratings: 1 to 5 stars, their mean and how many.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rating {
    pub average: f32,
    pub count: u64,
}

/// When the ratings were fetched last, and every rated project's [`Rating`] (None: that failed).
type Ratings = Option<Arc<HashMap<String, Rating>>>;
static RATINGS: Mutex<Option<(Instant, Ratings)>> = Mutex::new(None);

/// A project's rating as fetched last, without asking the network: None when the ratings
/// aren't known (not fetched, or the service didn't answer), `Some(None)` when it has none.
pub fn rating(id: &str) -> Option<Option<Rating>> {
    let ratings = RATINGS.lock().unwrap_or_else(|e| e.into_inner());
    let known = ratings.as_ref()?.1.as_ref()?;
    Some(known.get(id).copied())
}

/// The page that signs the player in with GitHub on the site and lets them rate `id`.
pub fn rate_url(id: &str) -> String {
    format!("{RATE}{id}")
}

/// Fetches the ratings again when the last try is ten minutes old: from `HORIZON_MOD_RATINGS`
/// (a file or an `https://` address, for a test registry), else [`RATINGS_URL`]; a local test
/// registry has none unless given. After a failure the browser shows downloads only.
fn refresh_ratings() {
    if RATINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|(at, _)| at.elapsed() < FRESH)
    {
        return;
    }
    let given = std::env::var("HORIZON_MOD_RATINGS")
        .ok()
        .filter(|v| !v.is_empty());
    if given.is_none() && local() {
        return;
    }
    let at = given.unwrap_or_else(|| RATINGS_URL.to_owned());
    let text = if at.starts_with("https://") {
        download::agent(&at).get(&at).call().ok().and_then(|r| {
            use std::io::Read;
            let mut text = String::new();
            r.into_reader()
                .take(MAX_RATINGS)
                .read_to_string(&mut text)
                .ok()
                .map(|_| text)
        })
    } else {
        fs::read_to_string(&at).ok()
    };
    let fetched = text.map(|t| Arc::new(parse_ratings(&t)));
    *RATINGS.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), fetched));
}

/// `{"projects": {"<id>": {"average", "count"}}}`, keeping only well-formed entries.
fn parse_ratings(text: &str) -> HashMap<String, Rating> {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(text) else {
        return HashMap::new();
    };
    let Some(projects) = json["projects"].as_object() else {
        return HashMap::new();
    };
    projects
        .iter()
        .filter_map(|(id, r)| {
            let average = r["average"].as_f64().filter(|a| (1.0..=5.0).contains(a))?;
            let count = r["count"].as_u64().filter(|&c| c > 0)?;
            index::valid_id(id).then(|| {
                (
                    id.clone(),
                    Rating {
                        average: average as f32,
                        count,
                    },
                )
            })
        })
        .collect()
}

/// The browser's kind for a registry kind; None for one the launcher doesn't install yet
/// (kinds newer than this launcher).
fn kind_of(kind: &index::Kind) -> Option<Kind> {
    match kind {
        index::Kind::Mod => Some(Kind::Mod),
        index::Kind::ResourcePack => Some(Kind::ResourcePack),
        index::Kind::Modpack => Some(Kind::Modpack),
        // Both go in shaderpacks/: the game reads `.hshader` packs and shaders/-folder zips.
        index::Kind::Shader | index::Kind::ShaderPack => Some(Kind::Shader),
        // Mixin mods: installed beside the others, compiled into the game by `native_mods`.
        index::Kind::NativeMod => Some(Kind::Mod),
        // Into a world the player picks ([`installed::install_datapack`]).
        index::Kind::DataPack => Some(Kind::DataPack),
        index::Kind::Other(_) => None,
    }
}

/// The registry kind whose category list a browser kind filters by (`page::categories`): a
/// native mod's list is a mod's, a shaders/-folder pack's a shader pack's.
fn categories_of(kind: Kind) -> &'static [&'static str] {
    index::page::categories(&match kind {
        Kind::Mod => index::Kind::Mod,
        Kind::ResourcePack => index::Kind::ResourcePack,
        Kind::Modpack => index::Kind::Modpack,
        Kind::Shader => index::Kind::Shader,
        Kind::DataPack => index::Kind::DataPack,
    })
}

/// The most tags the Filters panel offers for a kind.
const MAX_TAGS_SHOWN: usize = 30;

/// The tags the registry's projects of `kind` carry, plain ones only (as the site keeps them):
/// the most used first, then by name.
fn tags_of(index: &Index, kind: Kind) -> Vec<String> {
    let plain = |t: &str| {
        t.len() <= index::page::MAX_TAG
            && t.bytes().next().is_some_and(|b| b != b'-')
            && t.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for p in index
        .projects
        .iter()
        .filter(|p| p.companion_of.is_none() && kind_of(&p.kind) == Some(kind))
    {
        let mut own: Vec<&str> = p
            .tags
            .iter()
            .map(String::as_str)
            .filter(|t| plain(t))
            .collect();
        own.sort_unstable();
        own.dedup();
        for t in own {
            *uses.entry(t).or_default() += 1;
        }
    }
    let mut tags: Vec<(&str, usize)> = uses.into_iter().collect();
    tags.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    tags.into_iter()
        .take(MAX_TAGS_SHOWN)
        .map(|(t, _)| t.to_owned())
        .collect()
}

/// Where the registry's mod policy is: who owns and answers for a project, takedowns.
pub const POLICY: &str = "https://playhorizon.dev/mods/policy";

/// Whether the Horizon project made `p` (the mod policy's "Official": author Horizon, source in
/// the horizon-rust organisation).
pub fn official(p: &index::Project) -> bool {
    p.authors == ["Horizon"] && p.source.starts_with("https://github.com/horizon-rust/")
}

/// Whether the registry's project `id` is Horizon's own ([`official`]), by the index already read
/// (never the network); false when none was read.
pub fn is_official(id: &str) -> bool {
    official_in(known_index().as_deref(), id)
}

fn official_in(index: Option<&Index>, id: &str) -> bool {
    index.and_then(|i| i.project(id)).is_some_and(official)
}

/// What the player reads about a registry project before installing it: who made it, whether its
/// files are signed, and for a mod what it may do, in the game's words (Options > Mods). A native
/// mod says it runs with the player's rights, and how it fits the Horizon `instance` plays.
pub fn trust_and_capabilities(
    id: &str,
    instance: Option<&crate::instances::Instance>,
) -> Vec<String> {
    let Ok(index) = index() else {
        return Vec::new();
    };
    let Some(p) = index.project(id) else {
        return Vec::new();
    };
    let mut lines: Vec<_> = trust(&index, p).iter().map(Line::text).collect();
    if p.kind == index::Kind::NativeMod {
        if let Some(pin) = installable(&index, p).and_then(native_pin) {
            lines.push(
                instance
                    .and_then(|i| crate::native_fit::line(i, pin))
                    .unwrap_or_else(|| {
                        trf(
                            "Built for {build}",
                            &[("build", &crate::native_mods::sdk_cache::known_name(pin))],
                        )
                    }),
            );
        }
    }
    lines
}

fn trust(index: &Index, p: &index::Project) -> Vec<Line> {
    let mut lines = vec![
        Line::Author((!official(p)).then(|| p.authors.join(", "))),
        Line::Signed(p.key.is_some()),
    ];
    if p.kind == index::Kind::NativeMod {
        lines.push(Line::Native);
    }
    if let Some(v) = installable(index, p).filter(|_| p.kind == index::Kind::Mod) {
        lines.extend(
            v.capabilities
                .known()
                .iter()
                .map(|c| Line::Capability(c.describe())),
        );
        // Unknown capabilities are the project's verdict (`Project::blocked`), said once.
        if v.capabilities.is_empty() {
            lines.push(Line::LogOnly);
        }
    }
    lines
}

/// How long the registry lets a summary be: it cuts a longer one there, mid-word.
const SUMMARY_CUT: usize = 160;

/// A registry summary as players read it: one the registry cut mid-word ends at its last whole
/// word, with "…".
fn summary(text: &str) -> String {
    let cut = text.chars().count() >= SUMMARY_CUT
        && text.chars().last().is_some_and(char::is_alphanumeric);
    match text.rfind(char::is_whitespace).filter(|_| cut) {
        Some(end) => format!("{}…", text[..end].trim_end_matches([',', ';', ':'])),
        None => text.to_owned(),
    }
}

/// Why a project has versions for this game but none this Horizon may install.
enum Blocked {
    /// They ask for capabilities this Horizon doesn't have: made for the earlier mod system.
    EarlierSystem,
    /// They were taken down, for this reason.
    TakenDown(String),
    /// Shader packs made for this shader API, which the installed game doesn't serve.
    OtherShaderApi(String),
    /// Wasm mods whose versions for this game won't load on this Horizon.
    IncompatibleWasm(String),
    /// A required dependency has no installable build for this game.
    MissingDependency(index::MissingDependency),
}

fn missing_dependency_for(
    index: &Index,
    p: &index::Project,
    v: &index::Version,
) -> Option<index::MissingDependency> {
    index.missing_dependency_by(p, v, &|p, v| fits(index, p, v))
}

/// Whether the installed game may get `v` of `p`, its dependencies aside: made for this game, not
/// taken down, asking for no capability this launcher doesn't know, built with a mod SDK the
/// game's own fits and (a shader pack) for a shader API line it serves. Ordinary selection and
/// dependency resolution go by it.
fn fits(index: &Index, p: &index::Project, v: &index::Version) -> bool {
    v.targets(&p.kind, GAME) && otherwise_fits(index, p, v)
}

fn fits_explicitly(index: &Index, p: &index::Project, v: &index::Version) -> bool {
    v.targets_explicitly(&p.kind, GAME) && otherwise_fits(index, p, v)
}

fn otherwise_fits(index: &Index, p: &index::Project, v: &index::Version) -> bool {
    index.revoked(&p.id, &v.file.sha256).is_none()
        && unsupported_capabilities(&v.capabilities).is_none()
        && wasm::listed(v).is_none()
        && !needs_other_shader_api(p, v)
}

// Selection can reject a pack before staging reports the pinned shader's own error.
fn pinned_shader_error(index: &Index, dep: &index::MissingDependency) -> Option<String> {
    let index::DependencyFailure::Incompatible(version) = &dep.reason else {
        return None;
    };
    let p = index.project(&dep.id)?;
    let v = p.versions.iter().find(|v| v.version == *version)?;
    needs_other_shader_api(p, v).then(|| format!("{} {}.", p.name, other_shader_api(&v.api)))
}

fn missing_dependency_message(index: &Index, dep: &index::MissingDependency) -> String {
    pinned_shader_error(index, dep).unwrap_or_else(|| requirement_message(index, dep))
}

fn requirement_message(index: &Index, dep: &index::MissingDependency) -> String {
    use index::DependencyFailure as Failure;
    let name = dep.name.as_deref().unwrap_or(&dep.id);
    let needed = match dep.version.as_str() {
        "" | "*" => name.to_owned(),
        range => format!("{name} {range}"),
    };
    let why = match &dep.reason {
        Failure::Unlisted => tr("Not in Horizon's registry.").to_owned(),
        Failure::NotMod => tr("This project isn't a mod.").to_owned(),
        Failure::NoMatch => tr("No published file matches that requirement.").to_owned(),
        Failure::TakenDown(reason) => trf("Taken down: {reason}", &[("reason", reason)]),
        Failure::NotInPack => tr("This modpack doesn't include it.").to_owned(),
        Failure::SearchLimit => {
            return trf("{pack}'s dependencies go too deep.", &[("pack", name)]);
        }
        Failure::Conflict(version) => trf(
            "Version {version} was already selected and doesn't match.",
            &[("version", version)],
        ),
        Failure::Incompatible(version) => index
            .project(&dep.id)
            .and_then(|p| p.versions.iter().find(|v| v.version == *version))
            .and_then(|v| unsupported_capabilities(&v.capabilities).or_else(|| wasm::listed(v)))
            .unwrap_or_else(|| {
                trf(
                    "Version {version} isn't compatible with Minecraft {game}.",
                    &[("version", version), ("game", GAME)],
                )
            }),
    };
    trf("Requires {dep}: {why}", &[("dep", &needed), ("why", &why)])
}

/// Whether version `v` of `p` is a shader pack made for a shader API line the installed game
/// doesn't serve ([`crate::game_shader_api::served`]).
fn needs_other_shader_api(p: &index::Project, v: &index::Version) -> bool {
    p.kind == index::Kind::Shader
        && index::needs_other_shader_api(p, v, &crate::game_shader_api::served())
}

/// A project's newest version the installed game may get (`Index::installable`); a shader
/// pack's, for a shader API line that game serves.
fn installable<'a>(index: &Index, p: &'a index::Project) -> Option<&'a index::Version> {
    match p.kind {
        index::Kind::Shader => index.installable_for(p, GAME, &crate::game_shader_api::served()),
        index::Kind::Mod | index::Kind::NativeMod | index::Kind::Modpack => p
            .versions
            .iter()
            .find(|v| fits(index, p, v) && missing_dependency_for(index, p, v).is_none()),
        _ => index.installable(p, GAME),
    }
}

fn could_offer(index: &Index, p: &index::Project) -> bool {
    installable(index, p).is_some()
        || p.versions.iter().any(|v| {
            needs_api_match(&v.game)
                && fits_explicitly(index, p, v)
                && missing_dependency_for(index, p, v).is_none()
        })
}

/// Why a group cannot install for this game: every member is blocked, and the
/// reason is the primary's when it has one, else the first blocked member's.
/// A group with any installable member, primary or companion, is not blocked.
fn blocked(index: &Index, p: &index::Project) -> Option<Blocked> {
    if p.companion_of.is_some() {
        return blocked_single(index, p);
    }
    let group = index.group_of(p);
    if group.iter().any(|m| could_offer(index, m)) {
        return None;
    }
    blocked_single(index, p).or_else(|| group.iter().find_map(|m| blocked_single(index, m)))
}

fn blocked_single(index: &Index, p: &index::Project) -> Option<Blocked> {
    let for_game: Vec<&index::Version> = p
        .versions
        .iter()
        .filter(|v| v.targets_explicitly(&p.kind, GAME))
        .collect();
    if for_game.is_empty() {
        let earlier = p.kind == index::Kind::Mod
            && p.versions
                .iter()
                .any(|v| index::previous_game(&v.game, GAME));
        return earlier.then_some(Blocked::EarlierSystem);
    }
    if could_offer(index, p) {
        return None;
    }
    if p.kind == index::Kind::Shader {
        // Relax only the API check for browsing, keeping revocations and capability checks.
        let apis: Vec<_> = for_game.iter().map(|v| v.api.as_str()).collect();
        if let Some(v) = index.installable_for(p, GAME, &apis) {
            return Some(Blocked::OtherShaderApi(v.api.clone()));
        }
    }
    if p.kind == index::Kind::Mod {
        // Relax only the Wasm compatibility check for browsing, keeping revocations and
        // capability checks.
        if let Some(why) = for_game.iter().find_map(|v| {
            (v.capabilities.unknown().is_empty() && index.revoked(&p.id, &v.file.sha256).is_none())
                .then(|| wasm::listed(v))
                .flatten()
        }) {
            return Some(Blocked::IncompatibleWasm(why));
        }
    }
    if let Some(dep) = for_game.iter().find_map(|v| {
        (v.capabilities.unknown().is_empty()
            && index.revoked(&p.id, &v.file.sha256).is_none()
            && !needs_other_shader_api(p, v)
            && wasm::listed(v).is_none())
        .then(|| missing_dependency_for(index, p, v))
        .flatten()
    }) {
        return Some(Blocked::MissingDependency(dep));
    }
    let revoked = for_game
        .iter()
        .find_map(|v| index.revoked(&p.id, &v.file.sha256));
    Some(match revoked {
        Some(r) if for_game.iter().all(|v| v.capabilities.unknown().is_empty()) => {
            Blocked::TakenDown(r.reason.clone())
        }
        _ => Blocked::EarlierSystem,
    })
}

fn native_pin(v: &index::Version) -> Option<&str> {
    let (pin, _) = v.api.strip_prefix("native-1/")?.split_once('/')?;
    (!pin.is_empty()).then_some(pin)
}

fn built_for(index: &Index, p: &index::Project, blocked: Option<&Blocked>) -> Option<BuildTarget> {
    let v = installable(index, p).or_else(|| {
        p.versions
            .iter()
            .find(|v| v.targets_explicitly(&p.kind, GAME))
    })?;
    match p.kind {
        index::Kind::NativeMod => Some(BuildTarget::Native(Build::read(native_pin(v)?))),
        index::Kind::Mod => Some(BuildTarget::Mod(v.api.clone())),
        index::Kind::Shader => {
            let api = match blocked {
                Some(Blocked::OtherShaderApi(api)) => api,
                _ => &v.api,
            };
            Some(BuildTarget::Shader(api.clone()))
        }
        _ => None,
    }
}

fn project_of(index: &Index, p: &index::Project) -> Option<Project> {
    // A primary card's versions are its group's: a companion's game version
    // counts toward the one card.
    let group = if p.companion_of.is_none() {
        index.group_of(p)
    } else {
        vec![p]
    };
    let mut game_versions = Vec::new();
    for m in group {
        for v in &m.versions {
            for game in supported_games(m, v) {
                if !game_versions.contains(&game) {
                    game_versions.push(game);
                }
            }
        }
    }
    // Versions for this game, none of which this Horizon may install: say why, once, here.
    let why = blocked(index, p);
    let built_for = built_for(index, p, why.as_ref());
    let blocked = why.map(|why| match why {
        Blocked::TakenDown(reason) => {
            trf("Taken down: {reason}", &[("reason", &reason)]).to_string()
        }
        Blocked::EarlierSystem => {
            tr("Made for Horizon's earlier mod system: it can't be installed yet.").to_string()
        }
        Blocked::OtherShaderApi(api) => made_for_other_shader_api(&api),
        Blocked::IncompatibleWasm(why) => why,
        Blocked::MissingDependency(dep) => missing_dependency_message(index, &dep),
    });
    Some(Project {
        source: SourceId::Horizon,
        id: p.id.clone(),
        slug: p.id.clone(),
        title: p.name.clone(),
        summary: summary(&p.summary),
        author: p.authors.join(", "),
        // A primary card's downloads are its group's: every companion
        // package's files count toward the one card.
        downloads: if p.companion_of.is_none() {
            index.group_of(p).iter().map(|m| m.downloads).sum()
        } else {
            p.downloads
        },
        page: format!("{SITE}/{}", p.id),
        icon: p.icon.clone(),
        license: p.license.clone(),
        kind: kind_of(&p.kind)?,
        game_versions,
        loaders: vec![LOADER.into()],
        built_for,
        blocked,
    })
}

/// A Horizon registry project by id from the already-loaded index (never the network).
pub fn known_project(id: &str) -> Option<Project> {
    let index = known_index()?;
    let p = index.project(id)?;
    project_of(&index, p)
}

/// The dependencies of the Horizon registry project version this launcher would install
/// (see [`installable`]), resolved from the already-loaded index (never the network).
pub fn project_dependencies(id: &str) -> Vec<Dependency> {
    let Some(index) = known_index() else {
        return Vec::new();
    };
    let Some(p) = index.project(id) else {
        return Vec::new();
    };
    details_dependencies(&index, p)
}

fn dependencies_of(index: &Index, v: &index::Version) -> Vec<Dependency> {
    v.requirements()
        .iter()
        .map(|r| (r, DependencyKind::Required))
        .chain(
            v.optional_dependencies
                .iter()
                .map(|r| (r, DependencyKind::Optional)),
        )
        .map(|(r, kind)| Dependency {
            id: r.id.clone(),
            name: index.project(&r.id).map(|m| m.name.clone()),
            kind,
            version_req: (!r.version.is_empty()).then(|| r.version.clone()),
        })
        .collect()
}

/// Dependencies shown on a registry project's page: taken from the version [`install_from`]
/// would install ([`newest`]), falling back to the newest listed version only when none is
/// installable here.
fn details_dependencies(index: &Index, p: &index::Project) -> Vec<Dependency> {
    installable(index, p)
        .or_else(|| {
            p.versions
                .iter()
                .find(|v| v.targets_explicitly(&p.kind, GAME))
        })
        .or_else(|| p.versions.first())
        .map(|v| dependencies_of(index, v))
        .unwrap_or_default()
}

/// Version `v` of `p` as the browser shows it; blocked when taken down.
fn version_of(index: &Index, p: &index::Project, v: &index::Version) -> Version {
    Version {
        id: v.version.clone(),
        number: v.version.clone(),
        published: v.published.clone(),
        game_versions: supported_games(p, v),
        loaders: vec![LOADER.into()],
        files: vec![FileRef {
            url: v.file.url.clone(),
            name: v.file.name.clone(),
            size: v.file.size,
            sha512: None,
            sha256: Some(v.file.sha256.clone()),
            sha1: None,
            primary: true,
        }],
        required: v.requirements().iter().map(|r| r.id.clone()).collect(),
        optional: Vec::new(),
        dependencies: dependencies_of(index, v),
        pinned: Vec::new(),
        blocked: index
            .revoked(&p.id, &v.file.sha256)
            .map(|r| trf("Taken down: {reason}", &[("reason", &r.reason)]))
            .or_else(|| unsupported_capabilities(&v.capabilities))
            .or_else(|| {
                (index::previous_game(&v.game, GAME)
                    && !v.targets(&p.kind, GAME)
                    && p.kind == index::Kind::Mod)
                    .then(|| {
                        tr("Made for Horizon's earlier mod system: it can't be installed yet.")
                            .to_string()
                    })
            })
            .or_else(|| needs_other_shader_api(p, v).then(|| other_shader_api(&v.api)))
            .or_else(|| wasm::listed(v))
            .or_else(|| {
                missing_dependency_for(index, p, v)
                    .map(|dep| missing_dependency_message(index, &dep))
            }),
    }
}

/// Keep provenance first. The generic browser only sees game names, so advertise the current
/// release as a candidate here, while the registry kind and API are still available.
fn supported_games(p: &index::Project, v: &index::Version) -> Vec<String> {
    let mut games = vec![v.game.clone()];
    if needs_api_match(&v.game) && v.targets_explicitly(&p.kind, GAME) {
        games.push(GAME.to_owned());
    }
    games
}

fn incompatible_wasm(reason: &index::WasmIncompatible) -> String {
    match reason {
        index::WasmIncompatible::DeniedCalls(calls) => trf(
            "Incompatible WebAssembly mod: imports removed host calls ({calls}) and needs a rebuild.",
            &[("calls", &calls.join(", "))],
        ),
        index::WasmIncompatible::LegacyTransport => tr(
            "Incompatible WebAssembly mod: built for an older Horizon mod ABI and needs a rebuild.",
        )
        .to_string(),
    }
}

fn unsupported_capabilities(capabilities: &index::Capabilities) -> Option<String> {
    let unknown = capabilities.unknown();
    (!unknown.is_empty()).then(|| {
        trf(
            "Can't install: it was made for Horizon's earlier mod system ({names})",
            &[("names", &unknown.join(", "))],
        )
    })
}

/// A GitHub login as GitHub allows it (letters, digits, single dashes, at most 39), so an index
/// entry can't turn a link into something else.
fn github_login(login: &str) -> bool {
    (1..=39).contains(&login.len())
        && login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !login.starts_with('-')
        && !login.ends_with('-')
        && !login.contains("--")
}

/// The GitHub repository a project's `source` is in, `https://github.com/<owner>/<repo>`: a
/// deeper path (a folder of a monorepo) or a trailing `.git` names the same repository. None
/// when the source isn't on GitHub, or its owner or name isn't one GitHub allows.
pub fn github_repo(source: &str) -> Option<String> {
    let path = source.strip_prefix("https://github.com/")?;
    let mut parts = path.split(['/', '?', '#']);
    let owner = parts.next().filter(|o| github_login(o))?;
    let repo = parts.next()?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let allowed = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.');
    if repo.is_empty() || repo.len() > 100 || repo.starts_with('.') || !repo.bytes().all(allowed) {
        return None;
    }
    Some(format!("https://github.com/{owner}/{repo}"))
}

/// The words of a query found in a project's id, name, summary, authors or tags.
fn matches(p: &index::Project, text: &str) -> bool {
    let hay = format!(
        "{} {} {} {} {}",
        p.id,
        p.name,
        p.summary,
        p.authors.join(" "),
        p.tags.join(" ")
    )
    .to_lowercase();
    text.split_whitespace()
        .all(|word| hay.contains(&word.to_lowercase()))
}

/// The sorts the registry can honor: it has downloads and each version's publish day, but no
/// follows and no relevance score (its search is a word match).
pub const SORTS: [super::details::Sort; 3] = [
    super::details::Sort::Downloads,
    super::details::Sort::Newest,
    super::details::Sort::Updated,
];

/// The projects of the query's kind whose words match and that have every category and tag the
/// filters ask for, for this game unless `everything`: the
/// most downloaded first, or the newest (first published) or most recently updated (latest
/// version) when the query asks, ties by downloads; those no version of which installs here are
/// left out, or last with `everything`.
fn search_page(index: &Index, query: &Query) -> SearchPage {
    use super::details::Sort;
    // One card per group: only primary projects are listed, and a group's
    // words are every member's, so a companion's name finds its primary's
    // card in the primary's kind. A companion package is reached from
    // that card (its page), never as a card of its own here; looking one
    // up by id still works for old links ([`Registry::project`]).
    let found: Vec<&index::Project> = index
        .projects
        .iter()
        .filter(|p| {
            p.companion_of.is_none()
                && kind_of(&p.kind) == Some(query.kind)
                && (matches(p, &query.text)
                    || index
                        .companions_of(p.id.as_str())
                        .iter()
                        .any(|c| matches(c, &query.text)))
        })
        .filter(|p| {
            query
                .filters
                .categories
                .iter()
                .all(|c| p.categories.contains(c))
                && query.filters.tags.iter().all(|t| p.tags.contains(t))
        })
        // A group stays listed while any member supports the game: a primary
        // with no version for it may still have a companion that does.
        .filter(|p| {
            query.everything
                || index.group_of(p).iter().any(|m| {
                    m.versions
                        .iter()
                        .any(|v| v.targets_explicitly(&m.kind, GAME))
                })
        })
        .collect();
    let day = |p: &index::Project, newest: bool| {
        let days = index
            .group_of(p)
            .into_iter()
            .flat_map(|m| m.versions.iter().map(|v| v.published.as_str()));
        if newest { days.min() } else { days.max() }
            .unwrap_or("")
            .to_string()
    };
    let downloads = |p: &index::Project| index.group_of(p).iter().map(|m| m.downloads).sum::<u64>();
    match query.filters.sort {
        Some(Sort::Newest) => {
            let mut found = found;
            found.sort_by_cached_key(|p| {
                (
                    std::cmp::Reverse(day(p, true)),
                    std::cmp::Reverse(downloads(p)),
                )
            });
            return finish_search(index, query, found);
        }
        Some(Sort::Updated) => {
            let mut found = found;
            found.sort_by_cached_key(|p| {
                (
                    std::cmp::Reverse(day(p, false)),
                    std::cmp::Reverse(downloads(p)),
                )
            });
            return finish_search(index, query, found);
        }
        _ => {}
    }
    let mut found = found;
    found.sort_by_cached_key(|p| std::cmp::Reverse(downloads(p)));
    finish_search(index, query, found)
}

/// The rest of [`search_page`] on its sorted primary projects: the build filter
/// and blocked handling, then paging.
fn finish_search(index: &Index, query: &Query, found: Vec<&index::Project>) -> SearchPage {
    // Filter before paging. Install picks a native mod's version by what it uses, so only one
    // already known not to fit is ruled out: the page checks the others it shows.
    let plays = query
        .plays
        .as_ref()
        .filter(|_| query.filters.works_on && !query.everything);
    let mut found: Vec<_> = found
        .into_iter()
        .filter(|p| match (p.kind == index::Kind::NativeMod, plays) {
            (true, Some(plays)) => !fit::ruled_out(index, p, plays),
            _ => true,
        })
        .filter_map(|p| {
            let unavailable = match blocked(index, p) {
                None => false,
                Some(_) if query.everything => true,
                Some(
                    Blocked::OtherShaderApi(_)
                    | Blocked::IncompatibleWasm(_)
                    | Blocked::MissingDependency(_),
                ) if !query.filters.works_on => true,
                _ => return None,
            };
            Some((p, unavailable))
        })
        .collect();
    found.sort_by_key(|(_, blocked)| *blocked);
    let total = found.len();
    let projects: Vec<Project> = found
        .into_iter()
        .skip(query.offset)
        .take(query.limit)
        .filter_map(|(p, _)| project_of(index, p))
        .collect();
    let next = query.offset.saturating_add(projects.len());
    let next_offset = (query.limit > 0 && next < total).then_some(next);
    SearchPage {
        projects,
        next_offset,
        total: Some(total),
    }
}

#[cfg(test)]
fn search(index: &index::Index, query: &Query) -> Vec<Project> {
    search_page(index, query).projects
}

/// A project's screenshots as its page's gallery, in the index's order: those the registry
/// mirrored (`screenshots/<id>/`, served beside its icons), never another host's.
fn gallery_of(p: &index::Project) -> Vec<super::details::Image> {
    p.screenshots
        .iter()
        .filter(|url| super::images::refuse(url).is_none())
        .map(|url| super::details::Image {
            url: url.clone(),
            title: String::new(),
            description: String::new(),
            featured: false,
        })
        .collect()
}

/// A registry project's page body: its description, what it may do, a
/// modpack's mods, and its companion group: a companion package says which
/// primary project it belongs to, and a primary lists its components (each
/// installed on its own, from this page).
fn details_body(index: &Index, p: &index::Project) -> String {
    let newest = installable(index, p).or_else(|| p.versions.first());
    let mut body = String::new();
    if let Some(primary) = p.companion_of.as_deref().and_then(|id| index.project(id)) {
        body.push_str(&format!(
            "{}.\n\n",
            trf("Part of {title}", &[("title", &primary.name)])
        ));
    }
    body.push_str(&p.description);
    if let Some(v) = newest.filter(|v| !v.capabilities.is_empty()) {
        body.push_str("\n\n## What it may do\n\n");
        for c in v.capabilities.known() {
            body.push_str(&format!("- May {}\n", c.describe()));
        }
    }
    if let Some(v) = newest.filter(|v| !v.requires.is_empty()) {
        body.push_str(
            "\n\n## Its mods\n\nInstalled with it into its own profile, each checked:\n\n",
        );
        for r in &v.requires {
            let found = index
                .project(&r.id)
                .and_then(|m| Some((m, m.versions.iter().find(|w| w.version == r.version)?)));
            let Some((m, w)) = found else { continue };
            let may: Vec<&str> = w
                .capabilities
                .known()
                .iter()
                .map(|c| c.describe())
                .collect();
            let may = match may.is_empty() {
                true => String::new(),
                false => format!(": may {}", may.join(", ")),
            };
            body.push_str(&format!("- {} {}{may}\n", m.name, w.version));
        }
    }
    if p.companion_of.is_none() {
        let companions = index.companions_of(p.id.as_str());
        if !companions.is_empty() {
            body.push_str(&format!(
                "\n\n## {}\n\n{}\n\n",
                tr("Components"),
                tr("Companion packages of this project, each installed on its own:")
            ));
            for c in companions {
                let version = c
                    .versions
                    .first()
                    .map(|v| {
                        format!(
                            " {}",
                            trf(
                                "{version} for {game}",
                                &[("version", &v.version), ("game", &v.game)]
                            )
                        )
                    })
                    .unwrap_or_default();
                body.push_str(&format!("- {} ({}){version}\n", c.name, c.kind.name()));
            }
        }
    }
    body
}

/// The companion packages grouped under the primary project `id`, as
/// browser projects, by the index already read (never the network); empty
/// when `id` is no primary project, or none was read. Each installs on its
/// own, exactly as a card of its own would.
pub fn companion_projects(id: &str) -> Vec<Project> {
    known_index()
        .map(|i| companion_projects_in(&i, id))
        .unwrap_or_default()
}

fn companion_projects_in(index: &Index, id: &str) -> Vec<Project> {
    index
        .companions_of(id)
        .iter()
        .filter_map(|p| project_of(index, p))
        .collect()
}

/// The number of companion packages grouped under the primary project `id`,
/// by the index already read (never the network), without building `Project`
/// values for each companion.
pub fn companion_count(id: &str) -> usize {
    known_index()
        .map(|i| {
            i.companions_of(id)
                .iter()
                .filter(|p| kind_of(&p.kind).is_some())
                .count()
        })
        .unwrap_or(0)
}

/// How many companion packages of `id` are present in `installed`, by the
/// index already read, without building `Project` values for each companion.
pub fn installed_companion_count(id: &str, installed: &[installed::Entry]) -> usize {
    known_index()
        .map(|i| {
            i.companions_of(id)
                .iter()
                .filter(|p| {
                    kind_of(&p.kind).is_some() && installed.iter().any(|x| x.project == p.id)
                })
                .count()
        })
        .unwrap_or(0)
}

/// The titles of the companion packages grouped under `id` (see
/// [`companion_projects`]).
pub fn companion_titles(id: &str) -> Vec<String> {
    companion_projects(id)
        .iter()
        .map(|p| p.title.clone())
        .collect()
}

/// The primary project `id` is a companion of, when it is one, as a browser
/// project (see [`companion_projects`]).
pub fn companion_primary(id: &str) -> Option<Project> {
    let index = known_index()?;
    let p = index.project(id)?;
    let primary = index.primary_project(p);
    (primary.id != p.id)
        .then(|| project_of(&index, primary))
        .flatten()
}

/// The title of the primary project `id` is a companion of, when it is one:
/// what a row for the package says beside its own name.
pub fn primary_title(id: &str) -> Option<String> {
    let index = known_index()?;
    let p = index.project(id)?;
    let primary = index.primary_project(p);
    (primary.id != p.id && kind_of(&primary.kind).is_some()).then(|| primary.name.clone())
}

/// The registry as a browser source.
pub struct Registry;

impl Source for Registry {
    fn id(&self) -> SourceId {
        SourceId::Horizon
    }

    fn search(&self, query: &Query) -> Result<Vec<Project>, String> {
        self.search_page(query).map(|page| page.projects)
    }

    fn search_page(&self, query: &Query) -> Result<SearchPage, String> {
        let page = search_page(&*index()?, query);
        refresh_ratings();
        Ok(page)
    }

    fn project(&self, id: &str) -> Result<Project, String> {
        let index = index()?;
        let p = index
            .project(id)
            .ok_or_else(|| format!("{id} isn't in Horizon's registry."))?;
        project_of(&index, p).ok_or_else(|| {
            format!(
                "{} is a {} in Horizon's registry: this launcher can't install those yet.",
                p.name,
                p.kind.name()
            )
        })
    }

    fn versions(&self, project: &Project) -> Result<Vec<Version>, String> {
        let index = index()?;
        let p = project_in(&index, project)?;
        Ok(p.versions
            .iter()
            .map(|v| version_of(&index, p, v))
            .collect())
    }

    /// Only categories and tags: every registry file is for Horizon on the version it plays. The
    /// tags come from the index the search already read (never the network).
    fn tags(&self, kind: Kind) -> Result<super::details::Tags, String> {
        Ok(super::details::Tags {
            tags: known_index().map(|i| tags_of(&i, kind)).unwrap_or_default(),
            categories: categories_of(kind)
                .iter()
                .map(|name| super::details::Tag {
                    name: (*name).to_owned(),
                    header: "categories".into(),
                })
                .collect(),
            ..Default::default()
        })
    }

    fn details(&self, project: &Project) -> Result<Details, String> {
        refresh_ratings();
        let index = index()?;
        let p = project_in(&index, project)?;
        let newest_any = p.versions.first();
        let body = details_body(&index, p);
        // Who publishes it: the GitHub accounts the registry checked at submission.
        let owners = p.owners.iter().filter(|o| github_login(o)).map(|o| Link {
            label: format!("@{o}"),
            url: format!("https://github.com/{o}"),
        });
        Ok(Details {
            body,
            links: [
                Link {
                    label: "Source".into(),
                    url: p.source.clone(),
                },
                Link {
                    label: "Page".into(),
                    url: project.page.clone(),
                },
                Link {
                    label: "Report".into(),
                    url: format!("{REPORT}&title={}", p.id),
                },
            ]
            .into_iter()
            .chain(owners)
            .collect(),
            authors: p.authors.clone(),
            published: p
                .versions
                .last()
                .map(|v| v.published.clone())
                .unwrap_or_default(),
            updated: newest_any.map(|v| v.published.clone()).unwrap_or_default(),
            categories: p.categories.clone(),
            gallery: gallery_of(p),
            github: github_repo(&p.source).map(|url| GitHub {
                url,
                stars: p.stars,
            }),
            dependencies: details_dependencies(&index, p),
            ..Details::default()
        })
    }

    fn fetch(
        &self,
        file: &FileRef,
        folder: &Path,
        progress: &dyn Fn(f32),
    ) -> Result<PathBuf, String> {
        fetch(file, folder, &loaded()?.files, progress).map_err(String::from)
    }
}

/// The versions the player picked in game folder `home`, by mod id.
pub fn chosen(home: &Path) -> std::collections::BTreeMap<String, String> {
    fs::read(home.join("mod-browser/chosen-versions.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Downloads a registry file, checked; `file://` files only from a local index, and from the registry list's bases
/// only under them.
fn fetch(
    file: &FileRef,
    folder: &Path,
    files: &Files,
    progress: &dyn Fn(f32),
) -> Result<PathBuf, crate::download_retry::Failure> {
    match file.url.strip_prefix("file://").filter(|_| files.local) {
        Some(path) => {
            let path = local_path(path);
            let reader = fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
            download::save_from_anywhere(file, reader, folder, progress)
        }
        None => {
            let listed = |url: &str| files.list.as_ref().is_some_and(|l| l.allows(url));
            download::fetch_from(file, folder, &listed, progress)
        }
    }
}

/// The path of a `file:///` URL: on Windows `/C:/x` is `C:/x`.
fn local_path(path: &str) -> &str {
    match path.strip_prefix('/') {
        Some(rest) if cfg!(windows) && rest.get(1..2) == Some(":") => rest,
        _ => path,
    }
}

/// What the registry adds to an installed entry.
fn trust_label(trust: Trust) -> &'static str {
    match trust {
        Trust::Verified => "Verified",
        Trust::Unsigned => "Unsigned",
    }
}

/// The game folder path a registry project's file goes to.
fn relative(kind: Kind, id: &str, file_name: &str) -> Result<String, String> {
    match kind {
        Kind::Mod => Ok(format!("{}/{id}.hmod", java::MODS_DIR)),
        Kind::ResourcePack => Ok(format!("resourcepacks/{file_name}")),
        Kind::Shader => Ok(format!("shaderpacks/{file_name}")),
        Kind::Modpack => Err("A modpack installs as its own profile (pack::install).".into()),
        Kind::DataPack => Err("A data pack goes into a world (fetch_datapack).".into()),
    }
}

/// Installs a registry project into the game folder `home`: its newest version for this game that
/// the game the player runs can load, downloaded into `mod-browser/downloads/`, checked against
/// the index, then moved into place. A mod is `horizon-mods/<id>.hmod`, turned on in
/// `horizon-mods.txt`.
pub fn install(
    project: &Project,
    home: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<installed::Entry>, String> {
    let l = loaded()?;
    install_from(&l.index, &l.files, project, home, progress)
}

/// [`install`] that only goes forward: when it would put an older version of a mod in place of
/// the installed one, it stops with what `refusal` says about that mod and version.
pub fn install_forward(
    project: &Project,
    home: &Path,
    refusal: Refusal<'_>,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<installed::Entry>, String> {
    let l = loaded()?;
    let p = project_in(&l.index, project)?;
    let pick = Pick {
        exact: None,
        back: Some(refusal),
    };
    install_planned(&l.index, &l.files, p, home, pick, || Ok(()), progress)
}

fn project_in<'a>(index: &'a Index, project: &Project) -> Result<&'a index::Project, String> {
    index
        .project(&project.id)
        .ok_or_else(|| format!("{} isn't in Horizon's registry.", project.title))
}

/// How deep required dependencies are followed when installing a Horizon registry mod.
const MAX_DEPTH: usize = 4;

struct InstallStep<'a> {
    project: &'a index::Project,
    version: &'a index::Version,
    dependency: bool,
}

struct InstallPlanner<'a> {
    index: &'a Index,
    home: &'a Path,
    installed: &'a installed::Installed,
    root: Option<(&'a index::Project, &'a index::Version)>,
    selected: HashMap<&'a str, &'a index::Version>,
    steps: Vec<InstallStep<'a>>,
    downloads: Option<Downloads<'a>>,
    /// Takes no Wasm build the game can't be compared with ([`wasm::unverified`]), not even the
    /// newest one. Native replacements must be known to fit too. The update only warns
    /// about trials of files that were already installed.
    only_compared: bool,
}

/// These releases have no historical trial-build exception.
fn needs_api_match(game: &str) -> bool {
    !ordinary_game(game, GAME)
}

fn ordinary_game(source: &str, target: &str) -> bool {
    source == target || index::previous_game(source, target)
}

/// Check the verified native file before publishing or re-enabling an earlier release.
fn native_refusal(
    p: &index::Project,
    v: &index::Version,
    path: &Path,
) -> Result<Option<String>, String> {
    let target = crate::game_shader_api::wasm_target();
    let build = target
        .as_ref()
        .and_then(|t| t.native())
        .ok_or_else(|| fit::not_checked(p))?;
    match fit::fits(p, v, build, || Ok(path.to_owned()))? {
        Some(fit::Verdict::Fits) => Ok(None),
        None | Some(fit::Verdict::Unchecked) => Err(fit::not_checked(p)),
        Some(_) => Ok(Some(fit::none_fits(p, v, build))),
    }
}

/// Apply the same manifest checks while choosing a version and when installing or
/// re-enabling it. The registry does not list a Wasm mod's game internals.
fn package_refusal(
    p: &index::Project,
    v: &index::Version,
    package: &horizon_platform::mod_package::Package,
    path: &Path,
) -> Result<Option<String>, String> {
    package_refusal_for(p, v, package, path, GAME)
}

fn package_refusal_for(
    p: &index::Project,
    v: &index::Version,
    package: &horizon_platform::mod_package::Package,
    path: &Path,
    game: &str,
) -> Result<Option<String>, String> {
    if let Some(why) = wasm::inspect(package, path, !ordinary_game(&v.game, game))? {
        return Ok(Some(format!("{}: {why}", p.name)));
    }
    Ok(
        (v.game != game && !package.manifest.internals.is_empty()).then(|| {
            trf(
                "{mod} uses game internals and needs an update for Minecraft {game}.",
                &[("mod", &p.name), ("game", game)],
            )
            .to_string()
        }),
    )
}

/// Keep the verified candidate until publication. Separate subdirectories allow two
/// projects to use the same filename. The caller owns the staging directory.
struct Downloads<'a> {
    files: &'a Files,
    folder: &'a Path,
    progress: &'a dyn Fn(&str, f32),
    paths: HashMap<String, PathBuf>,
    /// The error to report when no mirror answered for a file.
    unanswered: std::cell::RefCell<Option<String>>,
}

impl Downloads<'_> {
    fn fetch(
        &self,
        index: &Index,
        p: &index::Project,
        v: &index::Version,
    ) -> Result<PathBuf, String> {
        let folder = tempfile::tempdir_in(self.folder)
            .map_err(|e| e.to_string())?
            .keep();
        let line = format!("{} {}", p.name, v.version);
        let file = &version_of(index, p, v).files[0];
        fetch(file, &folder, self.files, &|f| (self.progress)(&line, f)).map_err(|error| {
            let unanswered = error.unanswered();
            let message = String::from(error);
            if unanswered {
                self.unanswered.replace(Some(message.clone()));
            }
            message
        })
    }
}

impl<'a> InstallPlanner<'a> {
    fn new(index: &'a Index, home: &'a Path, installed: &'a installed::Installed) -> Self {
        Self {
            index,
            home,
            installed,
            root: None,
            selected: HashMap::new(),
            steps: Vec::new(),
            downloads: None,
            only_compared: false,
        }
    }

    /// Whether `v` of `p` is one this launcher may install now ([`fits`]).
    fn installable_now(&self, p: &index::Project, v: &index::Version) -> bool {
        fits(self.index, p, v)
    }

    /// Try only eligible versions, keeping an installed dependency when it still fits.
    /// No fallback on a bad download or malformed package, only a proven incompatibility, and
    /// then never to an older build whose SDK this game cannot be compared with.
    fn choose<'w>(
        &mut self,
        p: &'w index::Project,
        req: Option<&semver::VersionReq>,
        keep: bool,
    ) -> Result<Option<&'w index::Version>, String> {
        let preferred = keep.then(|| self.installed_satisfying(p, req)).flatten();
        let mut refused = None;
        let mut missing = None;
        let mut native = Vec::new();
        for v in preferred.into_iter().chain(p.versions.iter().filter(|v| {
            preferred.is_none_or(|old| old.file.sha256 != v.file.sha256)
                && req.is_none_or(|r| {
                    horizon_platform::mod_package::dependencies::parse_version(&v.version)
                        .is_ok_and(|ver| r.matches(&ver))
                })
        })) {
            if !self.installable_now(p, v) {
                if let Some(why) = wasm::listed(v).filter(|_| v.targets(&p.kind, GAME)) {
                    refused.get_or_insert(format!("{}: {why}", p.name));
                }
                continue;
            }
            // Before queuing this candidate, check the rest of the root's
            // requirements too. A sibling may need an older version of it.
            let (root, release) = self.root.unwrap_or((p, v));
            let mut selected = self.selected.clone();
            selected.insert(p.id.as_str(), v);
            if let Some(dep) = self.index.missing_dependency_with(
                root,
                release,
                &|p, v| fits(self.index, p, v),
                Some(&selected),
            ) {
                missing.get_or_insert(dep);
                continue;
            }
            if p.kind == index::Kind::NativeMod {
                native.push(v);
                continue;
            }
            if let Some(why) = self.probe(p, v, refused.as_deref())? {
                refused.get_or_insert(why);
            } else {
                return Ok(Some(v));
            }
        }
        match (refused, missing) {
            (Some(why), _) => Err(why),
            (None, Some(dep)) if keep && native.is_empty() => {
                Err(missing_dependency_message(self.index, &dep))
            }
            _ => self.choose_native(p, &native, preferred),
        }
    }

    /// The `installed` one of `offered`, native releases of `p`, unless it can't work; else the
    /// first that fits the game played, else the first that only a build can tell about. One that
    /// can't be compared with it (offline, a developer build) is never taken, except the one made for it.
    fn choose_native<'w>(
        &mut self,
        p: &index::Project,
        offered: &[&'w index::Version],
        installed: Option<&'w index::Version>,
    ) -> Result<Option<&'w index::Version>, String> {
        let first = offered.first().copied();
        let target = crate::game_shader_api::wasm_target();
        let build = target.as_ref().and_then(|target| target.native());
        let (Some(newest), true) = (first, self.downloads.is_some()) else {
            return Ok(first);
        };
        // The app's game has no published SDK to compare a mod with, so its compile on the phone
        // tells; a mod that fails there is left out of the build.
        if cfg!(target_os = "android") && build.is_none_or(|build| build.sdk_id().is_none()) {
            return Ok(first);
        }
        let build = build.ok_or_else(|| fit::not_checked(p))?;
        if let Some(v) = installed.filter(|v| offered.contains(v)) {
            let verdict = fit::fits(p, v, build, || self.checked_file(p, v))?;
            if verdict == Some(fit::Verdict::Fits)
                || (verdict == Some(fit::Verdict::Untested)
                    && (!self.only_compared || self.keeps_enabled(p, v)))
            {
                return Ok(Some(v));
            }
        }
        let made_for_it = fit::exact(offered, build);
        let mut untested = None;
        let mut refused = 0;
        for v in fit::compared(offered) {
            match fit::fits(p, v, build, || self.checked_file(p, v))? {
                Some(fit::Verdict::Fits) => return Ok(Some(v)),
                Some(fit::Verdict::Untested) if !self.only_compared => {
                    untested.get_or_insert(v);
                }
                Some(_) => refused += 1,
                // Nothing can be compared. A release that can't be read, though, is no reason to
                // go to an older one.
                None => {
                    return made_for_it
                        .filter(|_| build.sdk_id().is_none())
                        .or(untested)
                        .ok_or_else(|| fit::not_checked(p))
                        .map(Some);
                }
            }
        }
        match made_for_it.or(untested) {
            Some(v) => Ok(Some(v)),
            None if refused < offered.len() => Err(fit::none_found(p, refused, build)),
            None => Err(fit::none_fits(p, newest, build)),
        }
    }

    /// The file of native release `v`, checked against the index: the installed one when it is
    /// that file, else a download kept for the install.
    fn checked_file(&mut self, p: &index::Project, v: &index::Version) -> Result<PathBuf, String> {
        let ours = |e: &&installed::Entry| {
            e.version == v.version
                && index::sha256_file(&self.home.join(&e.file)).is_ok_and(|s| s == v.file.sha256)
        };
        if let Some(entry) = self.installed.find(SourceId::Horizon, &p.id).filter(ours) {
            return Ok(self.home.join(&entry.file));
        }
        let downloads = self.downloads.as_mut().ok_or("no folder to download to")?;
        if let Some(path) = downloads.paths.get(&v.file.sha256) {
            return Ok(path.clone());
        }
        let path = downloads.fetch(self.index, p, v)?;
        index::check_file(self.index, p, v, &path)?;
        downloads.paths.insert(v.file.sha256.clone(), path.clone());
        Ok(path)
    }

    /// Why `v` can't be installed, checked in its own file. `refused` is why a newer version
    /// couldn't be, when this one is only a fallback for it.
    fn probe(
        &mut self,
        p: &index::Project,
        v: &index::Version,
        refused: Option<&str>,
    ) -> Result<Option<String>, String> {
        let Some(downloads) = &mut self.downloads else {
            return Ok(None);
        };
        if p.kind != index::Kind::Mod {
            return Ok(None);
        }
        let relative = relative(Kind::Mod, &p.id, &v.file.name)?;
        let installed = self.installed.find(SourceId::Horizon, &p.id).filter(|e| {
            e.version == v.version && stale_entry(self.home, e, false, &relative).is_none()
        });
        let path = if let Some(entry) = installed {
            self.home.join(&entry.file)
        } else {
            downloads.fetch(self.index, p, v)?
        };
        index::check_file(self.index, p, v, &path)?;
        let package = horizon_platform::mod_package::Package::read(&path)?;
        let mut why = package_refusal(p, v, &package, &path)?;
        if why.is_none()
            && (refused.is_some() || self.only_compared)
            && wasm::unverified(&package, &path)?
        {
            let not_compared = || format!("{}: {}", p.name, wasm::not_comparable());
            why = Some(refused.map_or_else(not_compared, str::to_owned));
        }
        if installed.is_none() {
            if why.is_none() {
                downloads.paths.insert(v.file.sha256.clone(), path);
            } else {
                fs::remove_file(path).map_err(|e| e.to_string())?;
            }
        }
        Ok(why)
    }

    /// The dependency requires no install step. It is the same enabled file
    /// that the instance's update check already included in its world warning.
    fn keeps_enabled(&self, p: &index::Project, v: &index::Version) -> bool {
        self.installed
            .find(SourceId::Horizon, &p.id)
            .is_some_and(|e| {
                e.version == v.version
                    && e.checksum.strip_prefix("SHA-256:") == Some(v.file.sha256.as_str())
                    && !installed::file_missing(self.home, e)
                    && index::sha256_file(&self.home.join(&e.file))
                        .is_ok_and(|s| s == v.file.sha256)
                    && (!matches!(p.kind, index::Kind::Mod | index::Kind::NativeMod)
                        || java::is_enabled(self.home, &p.id))
            })
    }

    /// The installed version of `dep` when it satisfies `req` (any version when `None`) and
    /// is the file the index lists for it: version, recorded checksum and file digest agree.
    fn installed_satisfying<'w>(
        &self,
        dep: &'w index::Project,
        req: Option<&semver::VersionReq>,
    ) -> Option<&'w index::Version> {
        let e = self.installed.find(SourceId::Horizon, &dep.id)?;
        if req.is_some_and(|r| {
            !horizon_platform::mod_package::dependencies::parse_version(&e.version)
                .is_ok_and(|ver| r.matches(&ver))
        }) {
            return None;
        }
        dep.versions.iter().find(|w| {
            w.version == e.version
                && e.checksum.strip_prefix("SHA-256:") == Some(w.file.sha256.as_str())
                && !installed::file_missing(self.home, e)
                && index::sha256_file(&self.home.join(&e.file)).is_ok_and(|s| s == w.file.sha256)
        })
    }

    /// The installed version of `dep` when `v` would step it back.
    fn newer_installed(&self, dep: &index::Project, v: &index::Version) -> Option<&'a str> {
        let version = horizon_platform::mod_package::dependencies::parse_version;
        let e = self.installed.find(SourceId::Horizon, &dep.id)?;
        let back =
            matches!((version(&v.version), version(&e.version)), (Ok(v), Ok(now)) if v < now);
        (back && !installed::file_missing(self.home, e)).then_some(e.version.as_str())
    }

    fn add(
        &mut self,
        p: &'a index::Project,
        v: &'a index::Version,
        dependency: bool,
        depth: usize,
    ) -> Result<(), String> {
        if let Some(previous) = self.selected.get(p.id.as_str()) {
            if previous.version == v.version && previous.file.sha256 == v.file.sha256 {
                return Ok(());
            }
            return Err(trf(
                "{dep} is required at conflicting versions ({first} and {second}).",
                &[
                    ("dep", &p.name),
                    ("first", &previous.version),
                    ("second", &v.version),
                ],
            ));
        }
        if depth > MAX_DEPTH {
            return Err(trf(
                "{pack}'s dependencies go too deep.",
                &[("pack", &p.name)],
            ));
        }
        if depth == 0 {
            self.root = Some((p, v));
        }
        self.selected.insert(&p.id, v);
        if matches!(p.kind, index::Kind::Mod | index::Kind::NativeMod) {
            for req in v.requirements() {
                let dep = self.index.project(&req.id).ok_or_else(|| {
                    trf(
                        "{pack} needs {dep}, which isn't in Horizon's registry.",
                        &[("pack", &p.name), ("dep", &req.id)],
                    )
                })?;
                let dep_version = if req.sha256.is_empty() {
                    // A mod's own requirement (see `index::Requirement`): `version` is the
                    // manifest's version requirement, empty for any version. Resolve the
                    // newest installable version satisfying it, keeping an installed (or
                    // already-selected) one that satisfies it instead of replacing it.
                    let want = match req.version.as_str() {
                        "" => None,
                        _ => match semver::VersionReq::parse(&req.version) {
                            Ok(r) if r == semver::VersionReq::STAR => None,
                            Ok(r) => Some(r),
                            Err(_) => {
                                return Err(trf(
                                    "{pack} needs {dep} {version}, which isn't in Horizon's registry.",
                                    &[
                                        ("pack", &p.name),
                                        ("dep", &dep.name),
                                        ("version", &req.version),
                                    ],
                                ));
                            }
                        },
                    };
                    let satisfies = |w: &index::Version| {
                        want.as_ref().is_none_or(|r| {
                            horizon_platform::mod_package::dependencies::parse_version(&w.version)
                                .is_ok_and(|ver| r.matches(&ver))
                        })
                    };
                    match self.selected.get(req.id.as_str()) {
                        Some(&w) if satisfies(w) => w,
                        Some(w) => {
                            return Err(trf(
                                "{pack} needs {dep} {version}, but {selected} is already selected.",
                                &[
                                    ("pack", &p.name),
                                    ("dep", &dep.name),
                                    ("version", &req.version),
                                    ("selected", &w.version),
                                ],
                            ));
                        }
                        None => match self.choose(dep, want.as_ref(), true)? {
                            Some(w) => w,
                            None if want.is_none() => newest(self.index, dep)?,
                            None => {
                                if let Some(missing) = missing_dependency_for(self.index, p, v) {
                                    return Err(missing_dependency_message(self.index, &missing));
                                }
                                return Err(trf(
                                    "{pack} needs {dep} {version}, which isn't in Horizon's registry.",
                                    &[
                                        ("pack", &p.name),
                                        ("dep", &dep.name),
                                        ("version", &req.version),
                                    ],
                                ));
                            }
                        },
                    }
                } else {
                    dep.versions
                        .iter()
                        .find(|w| w.version == req.version && w.file.sha256 == req.sha256)
                        .ok_or_else(|| {
                            trf(
                                "{pack} needs {dep} {version}, which isn't in Horizon's registry.",
                                &[
                                    ("pack", &p.name),
                                    ("dep", &dep.name),
                                    ("version", &req.version),
                                ],
                            )
                        })?
                };
                // Another installed mod may need the newer one: going back is only ever the
                // player's own choice, for that mod itself.
                if let Some(now) = self.newer_installed(dep, dep_version) {
                    let needs = match req.version.as_str() {
                        "" | "*" => &dep_version.version,
                        range => range,
                    };
                    return Err(trf(
                        "{pack} needs {dep} {version}, but the newer {dep} {installed} is installed, which other mods may need.",
                        &[
                            ("pack", &p.name),
                            ("dep", &dep.name),
                            ("version", needs),
                            ("installed", now),
                        ],
                    ));
                }
                if !req.sha256.is_empty() && !self.selected.contains_key(dep.id.as_str()) {
                    if !self.installable_now(dep, dep_version) {
                        return Err(trf(
                            "{mod} {version} cannot be installed for this game.",
                            &[("mod", &dep.name), ("version", &dep_version.version)],
                        ));
                    }
                    // A checksum-pinned dependency bypasses choose(), even when it would
                    // re-enable a disabled file. Apply the same update rule here too.
                    if dep.kind == index::Kind::NativeMod && self.only_compared {
                        self.choose_native(dep, &[dep_version], Some(dep_version))?;
                    }
                    if let Some(why) = self.probe(dep, dep_version, None)? {
                        return Err(format!("{}: {why}", dep.name));
                    }
                }
                self.add(dep, dep_version, true, depth + 1)?;
            }
        }
        if dependency && self.keeps_enabled(p, v) {
            return Ok(());
        }
        self.steps.push(InstallStep {
            project: p,
            version: v,
            dependency,
        });
        Ok(())
    }
}

/// One installable version of a registry mod ([`candidates`]), newest first as the index lists them.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub version: String,
    pub sha256: String,
    /// Exact pins the version carries in the index (`v.requires`).
    pub requires: Vec<index::Requirement>,
}

/// The installable versions of registry mod `id` for this game, newest first: a version counts
/// when it isn't taken down, asks for no capability this build doesn't know and (for a shader
/// pack) is for a shader API line the installed game serves. GitHub Mods resolves the verified
/// archive's dependencies against its selection and the instance as well as the registry. None
/// when the registry has no project `id`; an empty list when it has one this installer can't
/// install as a mod (a modpack, a resource pack, or no version for this game).
pub fn candidates(id: &str) -> Result<Option<Vec<Candidate>>, String> {
    let index = index()?;
    let Some(p) = index.project(id) else {
        return Ok(None);
    };
    if !matches!(p.kind, index::Kind::Mod | index::Kind::NativeMod) {
        return Ok(Some(Vec::new()));
    }
    Ok(Some(
        p.versions
            .iter()
            .filter(|v| fits(&index, p, v))
            .map(|v| Candidate {
                version: v.version.clone(),
                sha256: v.file.sha256.clone(),
                requires: v.requires.clone(),
            })
            .collect(),
    ))
}

/// The registry version `version` of `id`, refusing files whose SHA-256 is not the pin `sha256`.
fn pinned_version<'a>(
    index: &'a Index,
    id: &str,
    version: &str,
    sha256: &str,
) -> Result<(&'a index::Project, &'a index::Version), String> {
    let p = index
        .project(id)
        .ok_or_else(|| format!("{id} isn't in Horizon's registry."))?;
    if !matches!(p.kind, index::Kind::Mod | index::Kind::NativeMod) {
        return Err(format!(
            "{} is a {} in Horizon's registry, not a mod: it can't be installed as a required mod.",
            p.name,
            p.kind.name()
        ));
    }
    let v = p
        .versions
        .iter()
        .find(|v| v.version == version)
        .ok_or_else(|| format!("{} {} isn't in Horizon's registry.", p.name, version))?;
    if v.file.sha256 != sha256 {
        return Err(format!(
            "{} {} isn't the pinned file (its SHA-256 is {}).",
            p.name, version, v.file.sha256
        ));
    }
    Ok((p, v))
}

/// Check the exact file fetched during GitHub dependency planning with
/// the same build and manifest rules used by the registry installer. `fallback`: a newer
/// version was refused, so one this game cannot be compared with is refused too.
pub(crate) fn dependency_refused(
    id: &str,
    version: &str,
    sha256: &str,
    package: &horizon_platform::mod_package::Package,
    path: &Path,
    fallback: bool,
) -> Result<bool, String> {
    let index = index()?;
    let (p, v) = pinned_version(&index, id, version, sha256)?;
    if !fits(&index, p, v) {
        return Ok(true);
    }
    Ok(p.kind == index::Kind::Mod
        && (package_refusal(p, v, package, path)?.is_some()
            || fallback && wasm::unverified(package, path)?))
}

/// Downloads the pinned registry version `version` of `id` into `folder` and checks it against
/// the index (size, SHA-256, signature and its own manifest), exactly as an install does, without
/// installing it: the caller reads what it declares before anything is committed.
pub fn fetch_verified(
    id: &str,
    version: &str,
    sha256: &str,
    folder: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<PathBuf, String> {
    let l = loaded()?;
    let (p, v) = pinned_version(&l.index, id, version, sha256)?;
    if project_of(&l.index, p).is_none() {
        return Err(format!("{} can't be installed here.", p.name));
    }
    let file = &version_of(&l.index, p, v).files[0];
    let line = format!("{} {}", p.name, v.version);
    let path = fetch(file, folder, &l.files, &|f| progress(&line, f))?;
    index::check_file(&l.index, p, v, &path)
        .inspect_err(|_| {
            let _ = fs::remove_file(&path);
        })
        .map(|_| path)
}

/// Installs the pinned registry version `version` of `id` into `home`, turned on and marked as
/// installed because another mod needs it. The version is downloaded and checked against the
/// index as every registry file is; a file whose SHA-256 is not the pin `sha256` is refused.
pub fn install_pinned(
    id: &str,
    version: &str,
    sha256: &str,
    home: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<installed::Entry>, String> {
    install_pin(
        id,
        version,
        sha256,
        home,
        progress,
        DependencySource::Registry,
    )
}

/// An approved GitHub Mods plan resolved the verified archive's requirements
/// against selected and installed packages. Recheck the exact file as usual.
pub(crate) fn install_github_pin(
    id: &str,
    version: &str,
    sha256: &str,
    home: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<installed::Entry>, String> {
    install_pin(
        id,
        version,
        sha256,
        home,
        progress,
        DependencySource::GithubPlan,
    )
}

enum DependencySource {
    Registry,
    GithubPlan,
}

fn install_pin(
    id: &str,
    version: &str,
    sha256: &str,
    home: &Path,
    progress: &dyn Fn(&str, f32),
    dependencies: DependencySource,
) -> Result<Vec<installed::Entry>, String> {
    let l = loaded()?;
    let (p, v) = pinned_version(&l.index, id, version, sha256)?;
    // A version already installed is reused only when it is the pinned file: an entry that
    // appeared since planning, or an earlier install of the same version from other bytes, is
    // refused instead of being turned on.
    let guard = |path: &Path| {
        index::check_file(&l.index, p, v, path).map_err(|e| {
            format!(
                "{} {} is already installed but is not the pinned file: {e} Remove it first.",
                p.name, v.version
            )
        })?;
        Ok(Some(true))
    };
    // Installed as a dependency in the same publication that adds the entry: a separate save
    // could fail after the file and enabled setting were already committed.
    let entry = install_version_with_jars(
        Install {
            dependencies,
            index: &l.index,
            files: &l.files,
            project: p,
            version: v,
        },
        home,
        guard,
        progress,
        |home, reqs| crate::jars::prepare(home, reqs, crate::jars::Permission::Allow),
        true,
    )?;
    Ok(vec![entry])
}

/// [`install`] from `index`: plans the full dependency set under the game-home lock, then
/// downloads, verifies, and activates all mods together as one staged change.
fn install_from(
    index: &Index,
    files: &Files,
    project: &Project,
    home: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<installed::Entry>, String> {
    let p = project_in(index, project)?;
    install_planned(index, files, p, home, Pick::default(), || Ok(()), progress)
}

/// Whether version `v` of a registry mod is older than version `than` of it.
fn older(v: &str, than: &str) -> bool {
    let version = horizon_platform::mod_package::dependencies::parse_version;
    matches!((version(v), version(than)), (Ok(v), Ok(than)) if v < than)
}

/// Whether installing version `number` over registry mod `entry` goes back to an older version,
/// which can lose what the newer one added to worlds: only done for a player who said so.
pub fn goes_back(entry: &installed::Entry, number: &str) -> bool {
    entry.source == SourceId::Horizon && entry.kind == Kind::Mod && older(number, &entry.version)
}

/// Says why the installed entry isn't replaced by this older version of it; `None` when it may be.
pub type Refusal<'a> = &'a dyn Fn(&installed::Entry, &str) -> Option<String>;

/// Which version [`install_planned`] installs.
#[derive(Clone, Copy, Default)]
struct Pick<'a> {
    /// This one, not the newest that fits.
    exact: Option<&'a index::Version>,
    /// Asked before an installed mod is replaced by an older version of it.
    back: Option<Refusal<'a>>,
}

/// Why an update leaves `entry` alone when `number` is the newest version for this game.
pub fn only_older(entry: &installed::Entry, number: &str) -> String {
    trf(
        "{mod} {installed} doesn't fit this Horizon version. {version} does, but it is older: install it from the Mods page if you want to go back.",
        &[
            ("mod", &entry.title),
            ("installed", &entry.number),
            ("version", number),
        ],
    )
}

/// The command that installs `project` in `instance` (none: the selected one) even where that goes
/// back to an older version.
pub fn go_back_command(project: &str, instance: Option<&str>) -> String {
    let there = instance.map_or_else(String::new, |name| format!(" --instance \"{name}\""));
    format!("horizon-launcher mods install {project} --source horizon --go-back{there}")
}

/// Why `mods install` doesn't put version `number` in place of `entry` unasked, and the `command`
/// that does.
pub fn asks_to_go_back(entry: &installed::Entry, number: &str, command: &str) -> String {
    trf(
        "{mod} {installed} doesn't fit this Horizon version. {version} does, but it is older: going back can lose what the newer version added to your worlds. To go back anyway: {command}",
        &[
            ("mod", &entry.title),
            ("installed", &entry.number),
            ("version", number),
            ("command", command),
        ],
    )
}

/// Whether the file of registry mod `entry` isn't the one that was installed.
fn changed_by_hand(home: &Path, entry: &installed::Entry) -> bool {
    let installed = entry.checksum.strip_prefix("SHA-256:");
    index::sha256_file(&home.join(&entry.file)).is_ok_and(|now| Some(now.as_str()) != installed)
}

/// The version updating mod `entry` of game folder `home` would install, when it is another one.
/// An installed build the game refuses gets the newest version that fits, even an older one: only
/// ever offered, as [`auto`] goes forward alone. One it still runs is never moved back, though an
/// install would pass over it (its dependency was taken down), nor is a file changed by hand or a
/// modpack's own mod.
pub fn update_for(home: &Path, entry: &installed::Entry) -> Result<Option<Version>, String> {
    let l = loaded()?;
    update_from(&l.index, &l.files, home, entry)
}

/// Whether the registry has a newer version of `entry` than the installed one, by the index already
/// read: with nothing to update to, that one doesn't fit the game. A file changed by hand isn't any
/// listed version.
pub fn newer_listed(home: &Path, entry: &installed::Entry) -> bool {
    !changed_by_hand(home, entry)
        && known_index().is_some_and(|index| {
            let p = index.project(&entry.project);
            p.and_then(|p| p.versions.iter().position(|v| v.version == entry.version))
                .is_some_and(|at| at > 0)
        })
}

/// [`update_for`] from `index`.
fn update_from(
    index: &Index,
    files: &Files,
    home: &Path,
    entry: &installed::Entry,
) -> Result<Option<Version>, String> {
    let p = index
        .project(&entry.project)
        .ok_or_else(|| format!("{} isn't in Horizon's registry.", entry.title))?;
    let _game = crate::game_shader_api::for_home(home);
    let listed = installable(index, p);
    let other = |v: Option<&index::Version>| {
        v.filter(|v| v.version != entry.version)
            .map(|v| version_of(index, p, v))
    };
    let older = |v: &index::Version| older(&v.version, &entry.version);
    let installed = installed::Installed::load(home)?;
    let mut planner = InstallPlanner::new(index, home, &installed);
    // Only a plain file is read: a pipe in its place would block here.
    let native = p.kind == index::Kind::NativeMod;
    let plain = matches!(p.kind, index::Kind::Mod | index::Kind::NativeMod)
        && !auto::in_pack(home)
        && fs::symlink_metadata(home.join(&entry.file)).is_ok_and(|m| m.is_file());
    if native && plain && changed_by_hand(home, entry) {
        return Ok(None);
    }
    let current = plain.then(|| planner.installed_satisfying(p, None));
    let Some(current) = current.flatten() else {
        let now = p.versions.iter().find(|v| v.version == entry.version);
        let stays = match p.kind {
            index::Kind::Mod => true,
            // Its dependency taken down doesn't stop a native mod from running either.
            index::Kind::NativeMod => now.is_none_or(|v| fits(index, p, v)),
            _ => false,
        };
        return Ok(other(listed.filter(|v| !(stays && older(v)))));
    };
    // What an install would choose: whether a version fits shows only in its own file. Asked once
    // for this game, file and offered versions, as the Mods page checks each time it opens.
    static CHOSEN: Mutex<BTreeMap<[String; 4], String>> = Mutex::new(BTreeMap::new());
    let chosen = || CHOSEN.lock().unwrap_or_else(|e| e.into_inner());
    let list = p.versions.iter().filter(|v| {
        v.targets(&p.kind, GAME)
            && index.revoked(&p.id, &v.file.sha256).is_none()
            && missing_dependency_for(index, p, v).is_none()
    });
    let game = if native {
        fit::game(list.clone().chain(std::iter::once(current)))
    } else {
        wasm::game_tag()
    };
    let list = list.map(|v| v.file.sha256.as_str()).collect::<String>();
    let list = index::sha256(list.as_bytes());
    let key = game.map(|game| [game, p.id.clone(), current.file.sha256.clone(), list]);
    let known = key.as_ref().and_then(|key| chosen().get(key).cloned());
    if let Some(v) = known
        .and_then(|known| p.versions.iter().find(|v| v.version == known))
        .filter(|v| planner.installable_now(p, v))
    {
        return Ok(other(Some(v)));
    }
    // Whether the game runs the installed build, whatever became of its dependencies in the index.
    let allowed = planner.installable_now(p, current);
    let runs = || -> Result<bool, String> {
        let path = home.join(&entry.file);
        if native {
            return Ok(allowed && fit::plays(p, current, path));
        }
        Ok(allowed && {
            let package = horizon_platform::mod_package::Package::read(&path)?;
            package_refusal(p, current, &package, &path)?.is_none()
        })
    };
    if listed.is_none_or(|v| v.version == current.version || older(v)) && runs()? {
        if let Some(key) = key {
            chosen().insert(key, current.version.clone());
        }
        return Ok(None);
    }
    // Outside the game folder: without its lock, an install could clear a staging folder in it.
    let staging = tempfile::tempdir().map_err(|e| e.to_string())?;
    planner.downloads = Some(Downloads {
        files,
        folder: staging.path(),
        progress: &|_, _| {},
        paths: HashMap::new(),
        unanswered: Default::default(),
    });
    let v = match planner.choose(p, None, false) {
        // Not checked (offline, say): a newer version stays on offer, and installing it says why.
        Err(_) if !native && listed.is_some_and(|v| v.version != current.version) => {
            return Ok(other(listed));
        }
        v => v?,
    };
    let v = match v {
        Some(v) if older(v) && runs()? => Some(current),
        v => v,
    };
    if let (Some(key), Some(v)) = (key, v) {
        chosen().insert(key, v.version.clone());
    }
    Ok(other(v))
}

/// Installs the version of `p` that `home`'s game can load, and what it needs.
/// `before_publish` runs once, after every download and check, right before the files are
/// published; what it returns (a lock) is held until they are all in place.
fn install_planned<G>(
    index: &Index,
    files: &Files,
    p: &index::Project,
    home: &Path,
    pick: Pick<'_>,
    before_publish: impl Fn() -> Result<G, String>,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<installed::Entry>, String> {
    let _game = crate::game_shader_api::for_home(home);
    // Before the version is picked: by the launcher's own line, a pack made only for the
    // game's line would look like one for another game.
    if p.kind == index::Kind::Shader {
        crate::game_shader_api::said().map_err(|e| format!("{}: {e}.", p.name))?;
    }
    let newest = pick.exact.map_or_else(|| newest(index, p), Ok)?;
    let _lock = crate::browser::lock_home(home).map_err(|e| e.to_string())?;
    let installed = installed::Installed::load(home)?;
    let mut planner = InstallPlanner::new(index, home, &installed);
    let staging;
    if matches!(p.kind, index::Kind::Mod | index::Kind::NativeMod) {
        staging = installed::staging(home)?;
        planner.downloads = Some(Downloads {
            files,
            folder: staging.path(),
            progress,
            paths: HashMap::new(),
            unanswered: Default::default(),
        });
    }
    let choose = matches!(p.kind, index::Kind::Mod | index::Kind::NativeMod);
    let v = if choose && pick.exact.is_none() {
        planner.choose(p, None, false)?.unwrap_or(newest)
    } else {
        newest
    };
    planner.add(p, v, false, 0)?;
    if let Some(refusal) = pick.back {
        for step in &planner.steps {
            let old = installed.find(SourceId::Horizon, &step.project.id);
            let number = &step.version.version;
            let old = old.filter(|old| goes_back(old, number));
            if let Some(why) = old.and_then(|old| refusal(old, number)) {
                return Err(why);
            }
        }
    }
    // Turned on or not: a switched-off native file replaced by another kind ends its build too.
    let native = |entry: &installed::Entry| {
        Path::new(&entry.file).starts_with(crate::native_mods::INSTALLED)
    };
    let was_native: Vec<String> = (planner.steps.iter())
        .map(|step| step.project.id.clone())
        .filter(|id| installed.find(SourceId::Horizon, id).is_some_and(native))
        .collect();
    let steps: Vec<StagedStep<'_>> = planner
        .steps
        .into_iter()
        .map(|step| StagedStep {
            project: step.project,
            version: step.version,
            as_dependency: Some(step.dependency),
            allow_explicit_target: !step.dependency
                && pick.exact.is_some_and(|v| std::ptr::eq(v, step.version)),
            staged: planner
                .downloads
                .as_ref()
                .and_then(|d| d.paths.get(&step.version.file.sha256))
                .map(PathBuf::as_path),
        })
        .collect();
    let had_native = !crate::native_status::enabled_now(home).is_empty();
    let done = install_staged(
        index,
        files,
        &steps,
        home,
        |_, _| Ok(Some(true)),
        before_publish,
        progress,
    )?;
    // The last native mod can have become WebAssembly or content. The files are in place
    // either way, and until the pin goes the build is left unused at launch.
    let left_native = !was_native.is_empty()
        && installed::Installed::load(home).is_ok_and(|now| {
            (was_native.iter())
                .any(|id| (now.find(SourceId::Horizon, id)).is_some_and(|e| !native(e)))
        });
    if had_native || left_native {
        if let Err(e) = crate::instances::release_native_pins(home) {
            eprintln!("{}: {e}", home.display());
        }
    }
    Ok(done)
}

/// Downloads the newest version of the registry's data pack `project` into `folder`, checked
/// against the index as every registry file is (size, SHA-256, signature, `pack.mcmeta` and
/// `data/`): the file and its version. [`installed::install_datapack`] puts it in a world.
pub fn fetch_datapack(
    project: &Project,
    folder: &Path,
    progress: &dyn Fn(f32),
) -> Result<(PathBuf, String), String> {
    let l = loaded()?;
    fetch_datapack_from(&l.index, &l.files, project, folder, progress)
}

fn fetch_datapack_from(
    index: &Index,
    files: &Files,
    project: &Project,
    folder: &Path,
    progress: &dyn Fn(f32),
) -> Result<(PathBuf, String), String> {
    let p = index
        .project(&project.id)
        .filter(|p| p.kind == index::Kind::DataPack)
        .ok_or_else(|| format!("{} isn't a data pack in Horizon's registry.", project.title))?;
    let v = newest(index, p)?;
    let file = &version_of(index, p, v).files[0];
    let path = fetch(file, folder, files, progress)?;
    index::check_file(index, p, v, &path).inspect_err(|_| {
        let _ = fs::remove_file(&path);
    })?;
    Ok((path, v.version.clone()))
}

/// A project's newest version for this game that wasn't taken down, asks for no capability this
/// Horizon doesn't know (as [`Index::installable`], which the page and automatic updates go by)
/// and, for a shader pack, is for a shader API line the installed game serves.
fn newest<'a>(index: &Index, p: &'a index::Project) -> Result<&'a index::Version, String> {
    let (mut taken_down, mut other_api, mut earlier, mut incompatible, mut missing_dep) =
        (None, None, None, None, None);
    for v in p.versions.iter().filter(|v| v.targets(&p.kind, GAME)) {
        if let Some(r) = index.revoked(&p.id, &v.file.sha256) {
            taken_down.get_or_insert(r);
        } else if let Some(why) = unsupported_capabilities(&v.capabilities) {
            earlier.get_or_insert(why);
        } else if needs_other_shader_api(p, v) {
            other_api.get_or_insert(v.api.as_str());
        } else if let Some(why) = wasm::listed(v) {
            incompatible.get_or_insert(why);
        } else if let Some(dep) = missing_dependency_for(index, p, v) {
            missing_dep.get_or_insert(dep);
        } else {
            return Ok(v);
        }
    }
    Err(
        match (taken_down, other_api, earlier, incompatible, missing_dep) {
            (_, Some(api), _, _, _) => format!("{} {}.", p.name, other_shader_api(api)),
            (_, None, _, Some(why), _) => format!("{}: {}", p.name, why),
            (_, None, _, None, Some(dep)) => pinned_shader_error(index, &dep)
                .unwrap_or_else(|| format!("{}: {}", p.name, requirement_message(index, &dep))),
            (_, None, Some(why), None, None) => format!("{}: {why}.", p.name),
            (Some(r), None, None, None, None) => format!("{} was taken down: {}", p.name, r.reason),
            (None, None, None, None, None) => trf(
                "{mod} has no version for {game} to install.",
                &[("mod", &p.name), ("game", GAME)],
            )
            .to_string(),
        },
    )
}

/// What the browser and the installed packs say of a shader pack made for shader API `api`,
/// which the installed game doesn't serve.
pub fn made_for_other_shader_api(api: &str) -> String {
    format!(
        "Made for shader API {api}: this Horizon serves {}.",
        crate::game_shader_api::served().join(", ")
    )
}

/// Why a shader pack made for shader API `api` doesn't run: the game's own words for it
/// (`horizon_shader_api::Manifest::parse`).
fn other_shader_api(api: &str) -> String {
    format!(
        "needs shader API {api}; this Horizon serves {}",
        crate::game_shader_api::served().join(", ")
    )
}

/// Installs version `v` of the registry's mod, resource pack or shader pack `p` into the game
/// folder `home`.
#[cfg(test)]
fn install_version(
    index: &Index,
    files: &Files,
    p: &index::Project,
    v: &index::Version,
    home: &Path,
    progress: &dyn Fn(&str, f32),
) -> Result<installed::Entry, String> {
    install_version_guarded(index, files, p, v, home, |_| Ok(Some(true)), progress)
}

/// An installed entry with nothing behind it that loads.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stale {
    /// Its file isn't there: the install replaces the entry and touches no file.
    Missing,
    /// A native mod in the format this Horizon retired (`horizon-native.json`, as `zoom` 2.0.0
    /// was before the id came back as a wasm mod), where a plain mod now installs. Left in
    /// `horizon-native-mods/`, it would count as a native mod to build that can't be read.
    Retired,
    /// A `.hmod` archive right where the new file goes that this Horizon can't read as a mod
    /// (as `zoom` 1.0.0 was, made for the earlier mod system): it is moved aside
    /// ([`displace`]) and the new file takes its place.
    Outdated,
}

/// Whether `old`'s file is gone, retired or outdated, where the new file goes to `relative`. Any
/// other error reading it (a file another program holds, no permission) is none of these: the
/// install inspects it and refuses.
fn stale_entry(home: &Path, old: &installed::Entry, native: bool, relative: &str) -> Option<Stale> {
    let path = home.join(&old.file);
    let plain = match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Stale::Missing),
        Err(_) => return None,
        Ok(meta) => meta.file_type().is_file(),
    };
    // Only a regular file is opened: a pipe could block here, under the instance's lock.
    if !plain || native {
        return None;
    }
    let archive = fs::File::open(&path)
        .ok()
        .filter(|f| f.metadata().is_ok_and(|m| m.is_file()))
        .and_then(|f| zip::ZipArchive::new(f).ok())?;
    if Path::new(&old.file).starts_with(crate::native_mods::INSTALLED) {
        let retired = archive.index_for_name("horizon-native.json").is_some();
        return retired.then_some(Stale::Retired);
    }
    // An archive that opens and still isn't a mod won't be one on a later try.
    let outdated = old.kind == Kind::Mod
        && old.file == relative
        && horizon_platform::mod_package::Package::read(&path).is_err();
    outdated.then_some(Stale::Outdated)
}

/// Allows retiring `old`'s native file, only when it is a plain file (never a link) right in
/// the instance's `horizon-native-mods/`, and no other entry of the browser's list names it.
fn check_retired<'a>(
    home: &Path,
    old: &installed::Entry,
    mut others: impl Iterator<Item = &'a installed::Entry>,
) -> Result<(), String> {
    let path = home.join(&old.file);
    let plain = fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file());
    let folder = fs::canonicalize(home.join(crate::native_mods::INSTALLED)).ok();
    let canonical = fs::canonicalize(&path).ok();
    let inside = canonical.as_deref().and_then(Path::parent) == folder.as_deref();
    let shared = others.any(|e| e.file == old.file);
    if !plain || folder.is_none() || !inside || shared {
        return Err(format!(
            "{}'s old native file {} wasn't removed: it isn't a file of its own in {}. Remove {}, then install it again.",
            old.title,
            old.file,
            crate::native_mods::INSTALLED,
            old.title
        ));
    }
    Ok(())
}

/// A name beside `file` that nothing has yet, made as an empty file so no later call gets it:
/// `<name>.replaced-<secs>`, then `-1`, `-2`… The game loads only `.hmod` files and mod folders
/// (`mod_package::find`), so it never reads one.
fn reserve_backup(file: &Path, secs: u64) -> Result<PathBuf, String> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    for n in 0u32.. {
        let suffix = if n == 0 {
            String::new()
        } else {
            format!("-{n}")
        };
        let backup = file.with_file_name(format!("{name}.replaced-{secs}{suffix}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&backup)
        {
            Ok(_) => return Ok(backup),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", backup.display())),
        }
    }
    unreachable!("a free name comes before u32 runs out")
}

/// Copies `old`'s outdated file at `target` aside, so the new one never overwrites it. Refused
/// when the instance's mod folder leads somewhere else (a link or junction) or the path is no
/// longer a plain file. The copy stays beside it under a name the game doesn't load.
/// It stays there for the player: nothing here says it is of no use (an older launcher
/// may not read a newer mod). `None` when it is gone by now.
fn displace(home: &Path, old: &installed::Entry, target: &Path) -> Result<Option<PathBuf>, String> {
    let folder = target.parent().and_then(|dir| fs::canonicalize(dir).ok());
    let inside = fs::canonicalize(home)
        .ok()
        .zip(folder)
        .is_some_and(|(home, dir)| {
            let named = |n: &std::ffi::OsStr| n.eq_ignore_ascii_case(java::MODS_DIR);
            dir.parent() == Some(&home) && dir.file_name().is_some_and(named)
        });
    if !inside {
        return Err(format!(
            "{}'s old file {} wasn't replaced: {} leads outside the game folder.",
            old.title,
            old.file,
            java::MODS_DIR
        ));
    }
    match fs::symlink_metadata(target) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(meta) if meta.file_type().is_file() => {}
        _ => {
            return Err(format!(
                "{}'s old file {} wasn't replaced: it isn't a plain file any more.",
                old.title, old.file
            ));
        }
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let backup = reserve_backup(target, secs)?;
    if let Err(e) = fs::copy(target, &backup) {
        let _ = fs::remove_file(&backup);
        return match e.kind() {
            std::io::ErrorKind::NotFound => Ok(None),
            _ => Err(format!("{}: {e}", target.display())),
        };
    }
    Ok(Some(backup))
}

/// [`install_version`], with `guard` asked about the downloaded file once it passed the index's
/// checks and before it replaces anything. It can refuse, choose the enabled state
/// or leave the existing setting alone (automatic updates).
fn install_version_guarded(
    index: &Index,
    files: &Files,
    p: &index::Project,
    v: &index::Version,
    home: &Path,
    guard: impl FnOnce(&Path) -> Result<Option<bool>, String>,
    progress: &dyn Fn(&str, f32),
) -> Result<installed::Entry, String> {
    install_version_with_jars_and_dep(
        Install {
            dependencies: DependencySource::Registry,
            index,
            files,
            project: p,
            version: v,
        },
        None,
        None,
        home,
        guard,
        || Ok(()),
        progress,
        |home, reqs| crate::jars::prepare(home, reqs, crate::jars::Permission::Allow),
    )
}

fn ensure_mod_jars(
    home: &Path,
    name: &str,
    package_path: &Path,
    prepare_jars: &mut impl FnMut(
        &Path,
        &[horizon_platform::mod_package::manifest::JarRequirement],
    ) -> Result<(), crate::jars::PrepareError>,
    progress: &dyn Fn(&str, f32),
) -> Result<(), String> {
    let package = horizon_platform::mod_package::Package::read_with(
        package_path,
        horizon_platform::mod_package::manifest::Rules::Built,
    )?;
    if package.manifest.jar.is_empty() {
        return Ok(());
    }
    let requirements = horizon_platform::mod_package::manifest::collect_jar_requirements([(
        package.manifest.id.as_str(),
        package.manifest.jar.as_slice(),
    )])
    .map_err(|error| crate::jars::LaunchError::Conflict(error).to_string())?;
    progress(
        &trf("Fetching original jars for {name}…", &[("name", name)]),
        0.0,
    );
    prepare_jars(home, &requirements).map_err(|error| {
        trf(
            "Could not fetch original jars for {name}: {error}",
            &[("name", name), ("error", &error.to_string())],
        )
    })
}

/// What [`install_version_with_jars`] installs.
struct Install<'a> {
    dependencies: DependencySource,
    index: &'a Index,
    files: &'a Files,
    project: &'a index::Project,
    version: &'a index::Version,
}

fn install_version_with_jars(
    install: Install<'_>,
    home: &Path,
    guard: impl FnOnce(&Path) -> Result<Option<bool>, String>,
    progress: &dyn Fn(&str, f32),
    prepare_jars: impl FnMut(
        &Path,
        &[horizon_platform::mod_package::manifest::JarRequirement],
    ) -> Result<(), crate::jars::PrepareError>,
    dependency: bool,
) -> Result<installed::Entry, String> {
    install_version_with_jars_and_commit(
        install,
        home,
        guard,
        || Ok(()),
        progress,
        prepare_jars,
        dependency,
    )
}

fn install_version_with_jars_and_commit(
    install: Install<'_>,
    home: &Path,
    guard: impl FnOnce(&Path) -> Result<Option<bool>, String>,
    before_publish: impl FnOnce() -> Result<(), String>,
    progress: &dyn Fn(&str, f32),
    prepare_jars: impl FnMut(
        &Path,
        &[horizon_platform::mod_package::manifest::JarRequirement],
    ) -> Result<(), crate::jars::PrepareError>,
    dependency: bool,
) -> Result<installed::Entry, String> {
    install_version_with_jars_and_dep(
        install,
        Some(dependency),
        None,
        home,
        guard,
        before_publish,
        progress,
        prepare_jars,
    )
}

/// One registry project version in a staged batch install ([`install_staged`]).
pub(super) struct StagedStep<'a> {
    pub(super) project: &'a index::Project,
    pub(super) version: &'a index::Version,
    pub(super) as_dependency: Option<bool>,
    /// Only the exact root release confirmed by the player can use the wider target rules.
    pub(super) allow_explicit_target: bool,
    /// A copy the caller already downloaded, to publish instead of fetching it again.
    pub(super) staged: Option<&'a Path>,
}

/// Downloads, checks, and activates every step in `steps` as one atomic staged change under
/// `home`'s lock. If any download, check, guard, jar preparation, or publish step fails, nothing
/// in `home` is modified and any previously installed files stay intact.
pub(super) fn install_staged<G>(
    index: &Index,
    files: &Files,
    steps: &[StagedStep<'_>],
    home: &Path,
    guard: impl FnMut(usize, &Path) -> Result<Option<bool>, String>,
    before_publish: impl FnOnce() -> Result<G, String>,
    progress: &dyn Fn(&str, f32),
) -> Result<Vec<installed::Entry>, String> {
    install_staged_with_jars(
        DependencySource::Registry,
        index,
        files,
        steps,
        home,
        guard,
        before_publish,
        progress,
        |home, reqs| crate::jars::prepare(home, reqs, crate::jars::Permission::Allow),
    )
}

#[allow(clippy::too_many_arguments)]
fn install_version_with_jars_and_dep(
    install: Install<'_>,
    as_dependency: Option<bool>,
    staged: Option<&Path>,
    home: &Path,
    guard: impl FnOnce(&Path) -> Result<Option<bool>, String>,
    before_publish: impl FnOnce() -> Result<(), String>,
    progress: &dyn Fn(&str, f32),
    prepare_jars: impl FnMut(
        &Path,
        &[horizon_platform::mod_package::manifest::JarRequirement],
    ) -> Result<(), crate::jars::PrepareError>,
) -> Result<installed::Entry, String> {
    let mut guard = Some(guard);
    let mut done = install_staged_with_jars(
        install.dependencies,
        install.index,
        install.files,
        &[StagedStep {
            project: install.project,
            version: install.version,
            as_dependency,
            allow_explicit_target: false,
            staged,
        }],
        home,
        |_, path| guard.take().expect("single step")(path),
        before_publish,
        progress,
        prepare_jars,
    )?;
    Ok(done.pop().expect("single step produces one entry"))
}

struct PreparedFile<'a> {
    project: &'a index::Project,
    old: Option<installed::Entry>,
    stale: Option<Stale>,
    target: PathBuf,
    staged_path: PathBuf,
    entry: installed::Entry,
}

#[allow(clippy::too_many_arguments)]
fn install_staged_with_jars<G>(
    dependencies: DependencySource,
    index: &Index,
    files: &Files,
    steps: &[StagedStep<'_>],
    home: &Path,
    mut guard: impl FnMut(usize, &Path) -> Result<Option<bool>, String>,
    before_publish: impl FnOnce() -> Result<G, String>,
    progress: &dyn Fn(&str, f32),
    mut prepare_jars: impl FnMut(
        &Path,
        &[horizon_platform::mod_package::manifest::JarRequirement],
    ) -> Result<(), crate::jars::PrepareError>,
) -> Result<Vec<installed::Entry>, String> {
    if steps.is_empty() {
        return Ok(Vec::new());
    }
    let _game = crate::game_shader_api::for_home(home);
    let _lock = crate::browser::lock_home(home).map_err(|e| e.to_string())?;
    let mut list = installed::Installed::load(home)?;
    let staging = installed::staging(home)?;

    let mut done = Vec::with_capacity(steps.len());
    let mut prepared = Vec::new();
    let mut enable_changes: Vec<(&str, bool)> = Vec::new();
    let mut jar_checks: Vec<(&str, PathBuf)> = Vec::new();
    let mut old_jars = Vec::new();
    let mut claimed_targets = std::collections::HashSet::new();
    // What earlier steps of this batch move away from: a later step may install there.
    let mut moved_projects = std::collections::HashSet::new();
    let mut released = std::collections::HashSet::new();

    // A pack and a planned install already chose their releases. Keep every
    // staged version fixed when checking the requirements of any one member.
    let staged: HashMap<_, _> = steps
        .iter()
        .map(|s| (s.project.id.as_str(), s.version))
        .collect();
    // Phase 1: Validate, download, verify, and run guards for every step before
    // touching any installed file, horizon-mods.txt, or mod-browser.json.
    for (idx, step) in steps.iter().enumerate() {
        let p = step.project;
        let v = step.version;
        let project =
            project_of(index, p).ok_or_else(|| format!("{} can't be installed here.", p.name))?;
        if let Some(r) = index.revoked(&p.id, &v.file.sha256) {
            return Err(format!("{} was taken down: {}", p.name, r.reason));
        }
        // Every install comes here, a modpack's pinned ones too: refused before the download.
        if p.kind == index::Kind::Shader {
            crate::game_shader_api::said().map_err(|e| format!("{}: {e}.", p.name))?;
        }
        if needs_other_shader_api(p, v) {
            return Err(format!("{} {}.", p.name, other_shader_api(&v.api)));
        }
        if let Some(why) = unsupported_capabilities(&v.capabilities).or_else(|| wasm::listed(v)) {
            return Err(format!("{}: {}", p.name, why));
        }
        // A registry plan must satisfy its own pins. An approved GitHub plan
        // also includes providers outside the registry, checked under home's lock.
        if matches!(dependencies, DependencySource::Registry) {
            if let Some(dep) =
                index.missing_dependency_with(p, v, &|p, v| fits(index, p, v), Some(&staged))
            {
                return Err(format!(
                    "{}: {}",
                    p.name,
                    missing_dependency_message(index, &dep)
                ));
            }
        }
        if !(v.targets(&p.kind, GAME)
            || step.allow_explicit_target && v.targets_explicitly(&p.kind, GAME))
        {
            return Err(trf(
                "{mod} has no version for {game} to install.",
                &[("mod", &p.name), ("game", GAME)],
            )
            .to_string());
        }
        let native = p.kind == index::Kind::NativeMod;
        let relative = match native {
            true => format!("{}/{}.hmod", crate::native_mods::INSTALLED, p.id),
            false => relative(project.kind, &p.id, &v.file.name)?,
        };
        let ours = |e: &installed::Entry| e.source == SourceId::Horizon && e.project == p.id;
        let old = list.entries.iter().find(|e| ours(e)).cloned();
        let stale = old
            .as_ref()
            .and_then(|old| stale_entry(home, old, native, &relative));
        // A native mod whose project is WebAssembly or content now: it loses access, so the
        // update replaces it. The other way adds native code and stays refused.
        let mut leaves_native = false;
        if let Some(old) = &old {
            let mut different = old.kind != project.kind;
            let path = home.join(&old.file);
            if !different && stale.is_none() && project.kind == Kind::Mod {
                let installed_native = index::native::holds(&path);
                let kind = if installed_native {
                    index::Kind::NativeMod
                } else {
                    index::Kind::Mod
                };
                index::inspect(&kind, &path)
                    .map_err(|e| format!("Cannot inspect installed {}: {e}", p.name))?;
                leaves_native = installed_native
                    && !native
                    && Path::new(&old.file).starts_with(crate::native_mods::INSTALLED);
                different = installed_native != native && !leaves_native;
            }
            if different {
                return Err(format!(
                    "{} has a different installed kind: remove it before installing this version.",
                    p.name
                ));
            }
        }
        if stale.is_none() && old.as_ref().is_some_and(|o| o.version == v.version) {
            let old = old.expect("checked");
            let installed_path = home.join(&old.file);
            if needs_api_match(&v.game) && project.kind == Kind::Mod {
                index::check_file(index, p, v, &installed_path)?;
                if native {
                    if let Some(why) = native_refusal(p, v, &installed_path)? {
                        return Err(why);
                    }
                }
            }
            if p.kind == index::Kind::Mod {
                let package = horizon_platform::mod_package::Package::read(&installed_path)?;
                if let Some(why) = package_refusal(p, v, &package, &installed_path)? {
                    return Err(why);
                }
            }
            let enabled = guard(idx, &installed_path)?;
            if project.kind == Kind::Mod {
                jar_checks.push((p.name.as_str(), installed_path));
            }
            if let (Kind::Mod, Some(on)) = (project.kind, enabled) {
                enable_changes.push((p.id.as_str(), on));
            }
            done.push(old);
            continue;
        }
        if let Some(old) = old
            .as_ref()
            .filter(|_| (native || leaves_native) && stale.is_none())
        {
            if changed_by_hand(home, old) {
                return Err(trf(
                    "{mod}'s file was changed by hand, so it is kept. Remove the mod first to install another version.",
                    &[("mod", &p.name)],
                ));
            }
        }
        let target = home.join(&relative);
        let taken_by = list.entries.iter().find(|e| {
            !ours(e)
                && e.file == relative
                && !(e.source == SourceId::Horizon && moved_projects.contains(e.project.as_str()))
        });
        let folder_mod = home.join(java::MODS_DIR).join(&p.id);
        if let Some(other) = taken_by {
            return Err(format!(
                "{relative} belongs to {}: remove it first.",
                other.title
            ));
        }
        if !claimed_targets.insert(relative.clone()) {
            return Err(trf(
                "{file} is already claimed by this install.",
                &[("file", &relative)],
            ));
        }
        let clash = target.exists()
            && old.as_ref().is_none_or(|o| o.file != relative)
            && !released.contains(&relative);
        if project.kind == Kind::Mod && (clash || (!native && folder_mod.exists())) {
            return Err(format!(
                "A mod with the id {} is already in {}: move it away first.",
                p.id,
                java::MODS_DIR
            ));
        }
        if clash {
            return Err(format!("{relative} is already there: move it away first."));
        }
        let line = format!("{} {}", p.name, v.version);
        let file = &version_of(index, p, v).files[0];
        let step_dir = staging.path().join(format!("step-{idx}"));
        fs::create_dir(&step_dir).map_err(|e| format!("{}: {e}", step_dir.display()))?;
        let path = match step.staged {
            Some(path) => path.to_owned(),
            None => fetch(file, &step_dir, files, &|f| progress(&line, f))?,
        };
        // A shader pack for a line the game serves and this launcher doesn't: the game checks it.
        let served = match p.kind {
            index::Kind::Shader => crate::game_shader_api::served(),
            _ => vec![horizon_shader_api::API.to_owned()],
        };
        let checked = index::check_file_for(index, p, v, &path, &served).and_then(|trust| {
            // Only Rust and TOML sources, for the mod the index names: nothing in it runs here.
            match native {
                true => {
                    index::native::Bundle::read(&path).and_then(|b| match b.manifest.id == p.id {
                        true => Ok(trust),
                        false => Err(format!("it is {}, not {}", b.manifest.id, p.id)),
                    })
                }
                false => Ok(trust),
            }
        });
        let trust = checked?;
        if native && needs_api_match(&v.game) {
            if let Some(why) = native_refusal(p, v, &path)? {
                return Err(why);
            }
        }
        if p.kind == index::Kind::Mod {
            let package = horizon_platform::mod_package::Package::read(&path)?;
            if let Some(why) = package_refusal(p, v, &package, &path)? {
                return Err(why);
            }
        }
        if let (Kind::Mod, Some(on)) = (project.kind, guard(idx, &path)?) {
            enable_changes.push((p.id.as_str(), on));
        }
        if project.kind == Kind::Mod {
            jar_checks.push((p.name.as_str(), path.clone()));
        }
        if let Some(old_entry) = old
            .as_ref()
            .filter(|o| o.kind == Kind::Mod && stale.is_none())
        {
            old_jars.extend(crate::jars::listed_in_package(&home.join(&old_entry.file)));
        }
        if let (true, Some(old_entry)) = (leaves_native || stale == Some(Stale::Retired), &old) {
            check_retired(home, old_entry, list.entries.iter().filter(|e| !ours(e)))?;
        }
        let entry = installed::Entry {
            source: SourceId::Horizon,
            project: p.id.clone(),
            slug: p.id.clone(),
            title: p.name.clone(),
            kind: project.kind,
            version: v.version.clone(),
            number: v.version.clone(),
            file: relative,
            checksum: format!("SHA-256:{}", v.file.sha256),
            page: project.page.clone(),
            dependency: old.as_ref().map_or(step.as_dependency == Some(true), |o| {
                o.dependency && step.as_dependency != Some(false)
            }),
            verdict: Some(trust_label(trust).into()),
            skipped: Vec::new(),
            namespaces: Vec::new(),
            required_deps: v.requirements().iter().map(|r| r.id.clone()).collect(),
            pinned_deps: Default::default(),
        };
        if let Some(old) = &old {
            moved_projects.insert(p.id.as_str());
            if old.file != entry.file {
                released.insert(old.file.clone());
            }
        }
        done.push(entry.clone());
        prepared.push(PreparedFile {
            project: p,
            old,
            stale,
            target,
            staged_path: path,
            entry,
        });
    }

    // Prepare any required original jars after all downloads and checks have passed,
    // still before any installed file or manifest is touched.
    for (name, path) in &jar_checks {
        ensure_mod_jars(home, name, path, &mut prepare_jars, progress)?;
    }

    // Phase 2: Displace outdated files (rolling back any backup copies on error),
    // then publish all file changes, horizon-mods.txt, and mod-browser.json together.
    let _held = before_publish()?;
    let settings = if enable_changes.is_empty() {
        None
    } else {
        Some(java::settings_many(home, &enable_changes)?)
    };
    let mut displaced: Vec<(&str, &str, PathBuf)> = Vec::new();
    for item in &prepared {
        if let (Some(Stale::Outdated), Some(old_entry)) = (item.stale, &item.old) {
            match displace(home, old_entry, &item.target) {
                Ok(Some(backup)) => {
                    displaced.push((&item.project.name, &item.entry.file, backup));
                }
                Ok(None) => {}
                Err(e) => {
                    for (_, _, backup) in &displaced {
                        let _ = fs::remove_file(backup);
                    }
                    return Err(e);
                }
            }
        }
    }
    for item in &prepared {
        list.entries
            .retain(|e| !(e.source == SourceId::Horizon && e.project == item.project.id));
        list.entries.push(item.entry.clone());
    }
    let file_changes: Vec<installed::FileChange<'_>> = prepared
        .iter()
        .map(|item| installed::FileChange {
            old: item.old.as_ref().map(|o| o.file.as_str()),
            new: Some((item.entry.file.as_str(), item.staged_path.as_path())),
            directory: false,
        })
        .collect();
    list.publish_batch(home, &file_changes, settings)
        .inspect_err(|_| {
            for (_, _, backup) in &displaced {
                let _ = fs::remove_file(backup);
            }
        })?;

    // Phase 3: Post-commit cleanup.
    crate::jars::prune_unused(home, &old_jars);
    for (name, file, backup) in displaced {
        eprintln!("{name}: kept your previous {file} as {}", backup.display());
    }
    Ok(done)
}

/// The mod id of an installed mod (`horizon-mods/<id>`, `horizon-mods/<id>.hmod` or
/// `horizon-native-mods/<id>.hmod`).
pub fn mod_id(entry: &installed::Entry) -> Option<&str> {
    if let Some(rest) = entry.file.strip_prefix(crate::native_mods::INSTALLED) {
        return rest.strip_prefix('/')?.strip_suffix(".hmod");
    }
    let rest = entry.file.strip_prefix(java::MODS_DIR)?.strip_prefix('/')?;
    Some(rest.strip_suffix(".hmod").unwrap_or(rest))
}

/// Turns the registry's files that were taken down off in the game folder `home`, and says
/// which. Their files stay, so the player sees them and can remove them.
pub fn turn_off_revoked(index: &Index, home: &Path) -> Vec<String> {
    let _lock = match crate::browser::lock_home(home) {
        Ok(guard) => guard,
        Err(e) => {
            eprintln!("Cannot lock mod browser in {}: {e}", home.display());
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for e in installed::Installed::for_display(home).entries {
        let hash = e.checksum.strip_prefix("SHA-256:").unwrap_or_default();
        let Some(r) = (e.source == SourceId::Horizon)
            .then(|| index.revoked(&e.project, hash))
            .flatten()
        else {
            continue;
        };
        if let (Kind::Mod, Some(id)) = (e.kind, mod_id(&e)) {
            if java::is_enabled(home, id) && java::set_enabled(home, id, false).is_ok() {
                out.push(format!(
                    "{} was taken down and is off: {}",
                    e.title, r.reason
                ));
            }
        } else if matches!(e.kind, Kind::ResourcePack | Kind::Shader) {
            out.push(format!(
                "{} was taken down: {} Remove it.",
                e.title, r.reason
            ));
        }
    }
    out
}

/// Before the game starts in `home`: its copy of the index becomes the one the verified registry list pins, so the
/// game reads what the launcher last verified (no waiting on the network). Then registry files taken down are
/// turned off by that index, and the index is fetched again in the background for the next start; nothing more
/// happens when nothing came from the registry.
pub fn before_play(home: &Path) {
    before_play_with(home, sync_copy)
}

/// Makes `home`'s copy of the registry index the one the verified list pins, never by the network: the game started
/// there reads what the launcher last verified. The index, None for a test registry or when there is none.
pub fn sync_copy(home: &Path) -> Option<String> {
    if location().is_some() {
        return None;
    }
    list::sync(home)
        .inspect_err(|e| eprintln!("Horizon: {e}"))
        .ok()
        .map(|(_, text)| text)
}

/// [`before_play`] with `sync` for [`sync_copy`].
fn before_play_with(home: &Path, sync: impl FnOnce(&Path) -> Option<String>) {
    let kept = sync(home);
    let from_registry = installed::Installed::for_display(home)
        .entries
        .iter()
        .any(|e| e.source == SourceId::Horizon);
    if !from_registry {
        return;
    }
    if let Some(index) = kept.and_then(|text| Index::parse(&text).ok()) {
        for line in turn_off_revoked(&index, home) {
            eprintln!("{line}");
        }
    }
    let home = home.to_owned();
    std::thread::spawn(move || {
        if let Ok(index) = index() {
            turn_off_revoked(&index, &home);
        }
    });
}

pub mod auto;
pub mod fit;
mod labels;
pub use labels::Target as BuildTarget;
use labels::{Build, Line};
#[cfg(test)]
mod jar_tests;
pub(super) mod list;
pub(crate) mod next_build;
pub mod pack;
#[cfg(test)]
mod tests;
