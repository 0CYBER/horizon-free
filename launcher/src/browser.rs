//! The mod browser's sources: search Modrinth and Horizon's registry for what
//! Horizon loads, say how well each result runs, and download a file only after its checksum
//! matches (docs/mod-browser.md).
//!
//! Offered: Java mods (Fabric, NeoForge, Forge), whose content Horizon ports and whose jar is
//! checked before install ([`java`]), modpacks (imported and ported), resource packs
//! (`resourcepacks/`) and data packs (into a world, [`installed::install_datapack`]). Java code
//! itself doesn't run in Horizon (docs/modding/src/how-to/content-mods.md).
pub mod details;
pub mod download;
pub mod horizon;
pub mod images;
pub mod installed;
pub mod java;
pub mod java_instance;
pub mod modrinth;

pub use details::{Dependency, DependencyKind};
pub use horizon_platform::mod_package::install_lock::{lock_home, try_lock_home, HomeLockGuard};

use serde::{Deserialize, Serialize};

/// The Minecraft version Horizon plays: the pinned version, so a port's regenerated
/// `crates/horizon-core/src/version.rs` moves it with everything else (docs/version-ports.md).
pub const GAME: &str = horizon_platform::version::VERSION_ID;

/// What a project is, as far as Horizon is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    ResourcePack,
    Modpack,
    /// A Java mod: its content is ported ([`java`]).
    Mod,
    /// A native Horizon shader pack (`.hshader`) or an Iris/OptiFine shader pack.
    Shader,
    /// A data pack: it goes into one world's `datapacks/` (`crate::datapacks`).
    DataPack,
}

impl Kind {
    pub const ALL: [Kind; 5] = [
        Kind::Mod,
        Kind::Modpack,
        Kind::ResourcePack,
        Kind::Shader,
        Kind::DataPack,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Mod => "Mods",
            Kind::ResourcePack => "Resource packs",
            Kind::Modpack => "Modpacks",
            Kind::Shader => "Shader packs",
            Kind::DataPack => "Data packs",
        }
    }

    /// The folder beside `options.txt` the file goes in; a modpack is imported, a mod ported
    /// and a data pack put in a world instead.
    pub fn folder(self) -> Option<&'static str> {
        match self {
            Kind::ResourcePack => Some("resourcepacks"),
            Kind::Shader => Some("shaderpacks"),
            Kind::Modpack | Kind::Mod | Kind::DataPack => None,
        }
    }
}

/// Where a project comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceId {
    Modrinth,
    CurseForge,
    /// Horizon's own registry of reviewed mods, modpacks and resource packs ([`horizon`]).
    Horizon,
}

impl SourceId {
    pub fn label(self) -> &'static str {
        match self {
            SourceId::Modrinth => "Modrinth",
            SourceId::CurseForge => "CurseForge",
            SourceId::Horizon => "Horizon",
        }
    }

    /// The one project search `text` names, by its slug or id, on a source that looks one up:
    /// `#pvc-plus`, `#oKsOeGEg`. It finds unlisted projects, which a search leaves out. A `#`
    /// alone names nothing.
    pub fn named(self, text: &str) -> Option<&str> {
        match self {
            SourceId::Modrinth => horizon_modrinth::parse_named(text),
            SourceId::CurseForge | SourceId::Horizon => None,
        }
    }

    /// The source a list names after the author ("from {source}") for project `id`: Modrinth and
    /// CurseForge always, Horizon's registry only for Horizon's own projects
    /// ([`horizon::official`]), so a contributor's project reads "by <author>" alone.
    pub fn shown_for(self, id: &str) -> Option<&'static str> {
        match self {
            SourceId::Horizon if !horizon::is_official(id) => None,
            _ => Some(self.label()),
        }
    }
}

/// How well a project runs in Horizon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Support {
    /// Made for the version Horizon plays, and Horizon reads everything it uses.
    Works,
    /// It loads, with the limit said.
    Partial(String),
    /// It can't run in Horizon: never offered for install.
    No(String),
}

impl Support {
    pub fn installable(&self) -> bool {
        !matches!(self, Support::No(_))
    }

    pub fn label(&self) -> &'static str {
        match self {
            Support::Works => "Works",
            Support::Partial(_) => "Partly",
            Support::No(_) => "Doesn't run",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Support::Works => None,
            Support::Partial(r) | Support::No(r) => Some(r),
        }
    }
}

/// A search result or a looked-up project.
#[derive(Clone, Debug, PartialEq)]
pub struct Project {
    pub source: SourceId,
    pub id: String,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub author: String,
    pub downloads: u64,
    /// The project's page on its source, for the player to read before installing.
    pub page: String,
    pub icon: Option<String>,
    pub license: String,
    pub kind: Kind,
    /// The Minecraft versions its files list, and the loaders (`fabric`, `neoforge`, `minecraft`...).
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    /// The build or API targeted by the registry version offered for installation.
    pub built_for: Option<horizon::BuildTarget>,
    /// Why no version of it can be installed here, when its source says so (a registry project
    /// whose versions for this game were taken down or made for the earlier mod system).
    pub blocked: Option<String>,
}

impl Project {
    pub fn built_for(&self) -> Option<String> {
        self.built_for.as_ref().map(horizon::BuildTarget::label)
    }

    pub fn support(&self) -> Support {
        self.support_for(&self.game_versions)
    }

    pub(super) fn support_for(&self, game_versions: &[String]) -> Support {
        match &self.blocked {
            Some(why) => Support::No(why.clone()),
            None => support(self.kind, game_versions, &self.loaders),
        }
    }

    /// The project as a data pack, for a search of data packs or an install into a world;
    /// its page is Modrinth's data pack page.
    pub fn as_datapack(self) -> Project {
        Project {
            page: match self.source {
                SourceId::Modrinth => {
                    horizon_modrinth::project_page_url(modrinth::SITE, "datapack", &self.slug)
                }
                _ => self.page,
            },
            kind: Kind::DataPack,
            ..self
        }
    }
}

/// One downloadable file of a version, with the checksums its source publishes.
#[derive(Clone, Debug, PartialEq)]
pub struct FileRef {
    pub url: String,
    pub name: String,
    pub size: u64,
    pub sha512: Option<String>,
    /// What Horizon's registry lists.
    pub sha256: Option<String>,
    pub sha1: Option<String>,
    pub primary: bool,
}

impl FileRef {
    /// The strongest checksum the source gives: what the download is checked against.
    pub fn checksum(&self) -> Option<(&'static str, &str)> {
        [
            ("SHA-512", &self.sha512),
            ("SHA-256", &self.sha256),
            ("SHA-1", &self.sha1),
        ]
        .into_iter()
        .find_map(|(algo, h)| Some((algo, h.as_deref()?)))
    }
}

/// A version of a project: its files and what it needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub id: String,
    pub number: String,
    pub published: String,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub files: Vec<FileRef>,
    /// Required dependencies, as project ids on the same source.
    pub required: Vec<String>,
    pub optional: Vec<modrinth::OptionalDependency>,
    /// Structured dependencies (required, optional, incompatible).
    pub dependencies: Vec<Dependency>,
    /// Required dependencies pinned to one version, as `(project id, version id)` on the same
    /// source (Modrinth's `version_id`). Only a Java instance's installer honours them
    /// ([`java_instance::plan`]); elsewhere they block the version ([`Version::why_blocked`]).
    pub pinned: Vec<(String, String)>,
    /// Why this version can't be downloaded from here (CurseForge authors can forbid it).
    pub blocked: Option<String>,
}

impl Version {
    /// The file to install: the primary one, else the first.
    pub fn file(&self) -> Option<&FileRef> {
        self.files
            .iter()
            .find(|f| f.primary)
            .or_else(|| self.files.first())
    }

    /// Why an installer that can't honour [`Self::pinned`] can't take this version, if it can't.
    pub fn why_blocked(&self) -> Option<String> {
        self.blocked.clone().or_else(|| {
            (!self.pinned.is_empty()).then(|| {
                crate::i18n::tr(
                    "This version has a required dependency pinned to a specific version. The installer cannot honor that pin.",
                )
                .into()
            })
        })
    }
}

/// A search.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub text: String,
    pub kind: Kind,
    /// Off: only what runs (made for [`GAME`]). On: everything of the kind, each result marked
    /// with how well it runs.
    pub everything: bool,
    pub offset: usize,
    pub limit: usize,
    pub filters: details::Filters,
    /// Resolved once on the search worker, when the instance's native build is known.
    pub plays: Option<crate::native_fit::Plays>,
}

impl Query {
    pub fn new(text: &str, kind: Kind) -> Self {
        Self {
            text: text.trim().to_owned(),
            kind,
            everything: false,
            offset: 0,
            limit: 20,
            filters: details::Filters::default(),
            plays: None,
        }
    }

    pub fn for_instance(&mut self, source: SourceId, instance: &crate::instances::Instance) {
        if source == SourceId::Horizon
            && self.kind == Kind::Mod
            && self.filters.works_on
            && !self.everything
        {
            self.plays = crate::native_fit::plays(instance);
        }
    }
}

/// A page can consume source hits that the launcher cannot turn into projects.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchPage {
    pub projects: Vec<Project>,
    pub next_offset: Option<usize>,
    pub total: Option<usize>,
}

/// A place projects come from.
pub trait Source: Send + Sync {
    fn id(&self) -> SourceId;
    fn search(&self, query: &Query) -> Result<Vec<Project>, String>;
    fn search_page(&self, query: &Query) -> Result<SearchPage, String> {
        let projects = self.search(query)?;
        let count = projects.len();
        let next_offset = (count > 0 && count == query.limit).then_some(query.offset + count);
        Ok(SearchPage {
            projects,
            next_offset,
            total: None,
        })
    }

    fn project(&self, id: &str) -> Result<Project, String>;
    /// Versions, newest first.
    fn versions(&self, project: &Project) -> Result<Vec<Version>, String>;
    /// The project's page: description, gallery, links, authors.
    fn details(&self, project: &Project) -> Result<details::Details, String> {
        Ok(details::Details {
            body: project.summary.clone(),
            ..details::Details::default()
        })
    }
    /// The values the search's filters can take for `kind`.
    fn tags(&self, _kind: Kind) -> Result<details::Tags, String> {
        Ok(details::Tags::default())
    }
    /// Downloads one of its files into `folder`, checked ([`download::fetch`]).
    fn fetch(
        &self,
        file: &FileRef,
        folder: &std::path::Path,
        progress: &dyn Fn(f32),
    ) -> Result<std::path::PathBuf, String> {
        download::fetch(file, folder, progress)
    }
}

/// What the launcher says wherever CurseForge would be.
pub const CURSEFORGE_UNAVAILABLE: &str =
    "CurseForge search and downloads are unavailable in the mod browser.";
/// What another source answers for shader packs: Horizon's own are on its registry only.
pub const SHADERS_ON_HORIZON: &str =
    "Horizon's shader packs are on Horizon's registry: pick Horizon.";
const SHADER_LOADERS: [&str; 2] = ["iris", "optifine"];

/// The sources this launcher uses: Modrinth and Horizon's registry. CurseForge is retained
/// as a recognized source ID, but is not available for search or install.
pub fn sources() -> Vec<Box<dyn Source>> {
    vec![Box::new(modrinth::Modrinth), Box::new(horizon::Registry)]
}

/// The source of that id, when this launcher can use it.
pub fn source(id: SourceId) -> Option<Box<dyn Source>> {
    sources().into_iter().find(|s| s.id() == id)
}

fn previous_registry_game(kind: Kind, game: &str) -> bool {
    kind != Kind::Modpack && horizon_platform::mod_package::index::previous_game(game, GAME)
}

/// How well a project of `kind` made for `game_versions` and `loaders` runs in Horizon.
pub fn support(kind: Kind, game_versions: &[String], loaders: &[String]) -> Support {
    use crate::i18n::{tr, trf};

    if loaders.iter().any(|l| l == horizon::LOADER) {
        if !game_versions.iter().any(|v| v == GAME)
            && game_versions
                .iter()
                .any(|v| previous_registry_game(kind, v))
        {
            return match kind {
                Kind::ResourcePack => Support::Partial(tr("Made for an older Minecraft version. Some resources may look wrong.").into()),
                Kind::DataPack => Support::Partial(tr("Made for an older Minecraft version. Confirm the compatibility warning before enabling it.").into()),
                _ => Support::Works,
            };
        }
        return match newest_release(game_versions)
            .filter(|_| !game_versions.iter().any(|v| v == GAME))
        {
            Some(other) => Support::No(trf("Made for Horizon on {other}.", &[("other", other)])),
            None => Support::Works,
        };
    }
    match kind {
        Kind::ResourcePack => {
            let mut warnings = Vec::new();
            if !game_versions.iter().any(|v| v == GAME) {
                warnings.push(match newest_release(game_versions) {
                    Some(newest) => trf(
                        "Made for {newest}: it loads with vanilla's compatibility warning, and \
                         what changed since may look wrong.",
                        &[("newest", newest)],
                    ),
                    None => tr("Lists no Minecraft version.").into(),
                });
            }
            if loaders.iter().any(|l| matches!(l.as_str(), "modded" | "core-shaders")) {
                warnings.push(tr("Core shaders or modded features in this pack may not work in Horizon.").into());
            }
            if warnings.is_empty() {
                Support::Works
            } else {
                Support::Partial(warnings.join(" "))
            }
        }
        Kind::Modpack => {
            Support::Partial(tr("Horizon runs the mods it can port, from your own downloads.").into())
        }
        Kind::Shader => Support::Partial(
            tr("Horizon's shader loader can open Iris and OptiFine packs. Some effects may differ.").into(),
        ),
        Kind::DataPack => {
            if game_versions.iter().any(|v| v == GAME) {
                return Support::Partial(datapack_support().into());
            }
            let made_for = match newest_release(game_versions) {
                Some(newest) => trf("Made for {newest}: the game may refuse it.", &[("newest", newest)]),
                None => tr("Lists no Minecraft version.").into(),
            };
            Support::Partial(format!("{made_for} {}", datapack_support()))
        }
        Kind::Mod => {
            if !loaders.iter().any(|l| java::LOADERS.contains(&l.as_str())) {
                Support::No(tr("Not a Fabric, NeoForge or Forge mod.").into())
            } else if !game_versions.iter().any(|v| portable_version(v)) {
                let newest = newest_release(game_versions).unwrap_or_else(|| tr("an unknown version"));
                Support::No(trf(
                    "Made for {newest}: Horizon ports mods made for 1.21 and later.",
                    &[("newest", newest)],
                ))
            } else {
                Support::Partial(
                    tr("Not checked yet: the launcher reads its jar to say what of it ports.").into(),
                )
            }
        }
    }
}

/// What a data pack does in Horizon today, said before install; the install says it for the
/// pack's own files (`crate::datapacks::coverage`).
pub fn datapack_support() -> &'static str {
    crate::i18n::tr(
        "Horizon runs a data pack's functions, function tags, predicates, item modifiers, recipes, loot tables, advancements, villager trades, damage types, most tags and most worldgen (biomes, features, structures, dimensions). Other files, such as world presets, are not read yet.",
    )
}

/// A Minecraft version whose mods port-pack carries over: 1.21 and later (the data folders
/// took their current names in 1.21).
pub fn portable_version(v: &str) -> bool {
    let parts: Vec<u32> = v.split('.').map_while(|p| p.parse().ok()).collect();
    match parts.as_slice() {
        [1, minor, ..] => *minor >= 21 && v.split('.').count() == parts.len(),
        [year, ..] => *year >= 26 && v.split('.').count() == parts.len(),
        [] => false,
    }
}

/// The newest plain release (`1.21.4`, `26.2`) in a list of Minecraft versions.
fn newest_release(versions: &[String]) -> Option<&str> {
    versions
        .iter()
        .filter(|v| {
            v.split('.')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        })
        .max_by_key(|v| {
            v.split('.')
                .map(|p| p.parse::<u32>().unwrap_or(0))
                .collect::<Vec<_>>()
        })
        .map(String::as_str)
}

/// The version to install: the newest one that runs, or with `everything` the newest at all.
/// `versions` is newest first, as [`Source::versions`] gives them.
pub fn pick(kind: Kind, versions: &[Version], everything: bool) -> Option<&Version> {
    let mut usable = versions
        .iter()
        .filter(|v| v.why_blocked().is_none() && v.file().is_some());
    if versions
        .iter()
        .any(|v| v.loaders.iter().any(|l| l == horizon::LOADER))
    {
        return usable.find(|v| {
            v.game_versions
                .iter()
                .any(|g| g == GAME || previous_registry_game(kind, g))
        });
    }
    if kind == Kind::Mod {
        let java = |v: &&Version| {
            v.loaders
                .iter()
                .any(|l| java::LOADERS.contains(&l.as_str()))
        };
        let made_for = |v: &&Version| v.game_versions.iter().any(|g| g == GAME);
        let ported = |v: &&Version| v.game_versions.iter().any(|g| portable_version(g));
        return usable
            .clone()
            .filter(java)
            .find(made_for)
            .or_else(|| usable.filter(java).find(|v| everything && ported(v)));
    }
    if kind == Kind::DataPack {
        // Most data packs on Modrinth ship a mod build too: only the data pack files.
        let mut packs = usable.filter(|v| v.loaders.iter().any(|l| l == "datapack"));
        let made_for = |v: &&Version| v.game_versions.iter().any(|g| g == GAME);
        return packs
            .clone()
            .find(made_for)
            .or_else(|| packs.find(|_| everything));
    }
    if kind == Kind::Shader {
        return usable.find(|v| {
            v.loaders
                .iter()
                .any(|l| SHADER_LOADERS.contains(&l.as_str()))
        });
    }
    let runs = |v: &&Version| match support(kind, &v.game_versions, &v.loaders) {
        Support::Works => true,
        // A modpack's version is for its own Minecraft.
        Support::Partial(_) => kind != Kind::ResourcePack,
        Support::No(_) => false,
    };
    if let Some(v) = usable.clone().find(runs) {
        return Some(v);
    }
    usable.find(|v| everything && support(kind, &v.game_versions, &v.loaders).installable())
}

/// A file name from a source, kept only when it is one plain name: no folders, no `..`, no
/// hidden file, nothing a file system would read as something else.
pub fn safe_name(name: &str) -> Option<&str> {
    let ok = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && !name.ends_with(['.', ' '])
        && name.chars().all(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        });
    // Windows opens a device for CON, NUL.jar, COM1.zip and so on, whatever follows the first dot.
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|port| {
            stem.strip_prefix(port).is_some_and(|n| {
                let mut digits = n.chars();
                matches!(digits.next(), Some('0'..='9' | '¹' | '²' | '³'))
                    && digits.next().is_none()
            })
        });
    // Bidirectional and invisible marks that make a shown name read as another.
    let disguised = name.chars().any(|c| {
        matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
    });
    (ok && !device && !disguised).then_some(name)
}

/// The name a source's file is saved under: its own name with the characters Windows reserves
/// for paths (`: * ? " < > |`) made `-`, as Modrinth names a pack after a project whose title
/// holds a `:`. Whatever else [`safe_name`] refuses (separators, devices, disguising marks) is
/// still refused.
pub fn plain_name(name: &str) -> Option<String> {
    let mapped: String = name
        .chars()
        .map(|c| match c {
            ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c => c,
        })
        .collect();
    safe_name(&mapped).map(str::to_owned)
}

#[cfg(test)]
mod tests;
