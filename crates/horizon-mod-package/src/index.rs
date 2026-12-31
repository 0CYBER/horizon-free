//! The mod registry's index, `index.json` (docs/modding/src/reference/registry-index.md): every
//! reviewed mod and modpack, its versions, the file of each with its size,
//! SHA-256 and minisign signature, and the files taken down. The launcher
//! reads it to browse and install, the website to show it, and the
//! registry's CI writes it.
//!
//! [`check_file`] is what a file must pass before it is installed: its size
//! and hash are the ones the index lists, its signature verifies against the
//! project's pinned key, and what its own manifest says matches the entry.
use crate::{
    Capability, Package,
    modpack::{self, Modpack},
};
use mod_vocab::Side;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::Path,
};

/// The index format this build reads and writes. A reader refuses a newer
/// one rather than misread it.
pub const SCHEMA: u32 = 1;
/// The biggest file the registry takes (a `.hmod` with content, a `.hpack`).
pub const MAX_FILE: u64 = 64 << 20;
/// The shader API line this build serves; the registry reports it from `/healthz`.
pub const SHADER_API: &str = horizon_shader_api::API;
/// The biggest native binary build ID, in bytes.
pub const MAX_NATIVE_BUILD: usize = 128;
/// Where files may be downloaded from: the registry's release assets.
pub const FILE_HOST: &str = "https://github.com/horizon-rust/horizon-mods/releases/download/";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Index {
    pub schema: u32,
    /// When CI built it, RFC 3339.
    #[serde(default)]
    pub generated: String,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub revoked: Vec<Revoked>,
    /// What [`Index::parse`] left out because it breaks a rule, with the reasons: the rest of
    /// the index still loads. Never written.
    #[serde(skip)]
    pub left_out: Vec<LeftOut>,
}

/// A project, a version or a takedown [`Index::parse`] left out, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct LeftOut {
    pub id: String,
    /// None: the whole project (or the takedown).
    pub version: Option<String>,
    pub reason: String,
}

impl LeftOut {
    fn project(p: &Project, reason: String) -> LeftOut {
        LeftOut {
            id: p.id.clone(),
            version: None,
            reason,
        }
    }
    fn version(id: &str, v: &Version, reason: String) -> LeftOut {
        LeftOut {
            id: id.to_string(),
            version: Some(v.version.clone()),
            reason,
        }
    }
}

/// What a project is. New kinds (data packs, worlds, themes) can be added
/// without a new schema: a reader keeps a kind it doesn't know as
/// [`Kind::Other`] and doesn't offer it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum Kind {
    /// A `.hmod` of content only.
    Mod,
    /// A native source bundle, compiled into an isolated game build and published as a `.hmod`.
    NativeMod,
    /// A `.hpack`: registry mods played together as a profile.
    Modpack,
    /// A resource pack (`.zip` with `pack.mcmeta`) made or tested for Horizon.
    ResourcePack,
    /// A Horizon shader pack (`.hshader`, the native WGSL format of
    /// docs/shaders.md).
    Shader,
    /// A `shaders/`-folder shader pack (`.zip`, the format `horizon-shaders` loads), listed by
    /// its author under a licence that allows it.
    ShaderPack,
    /// A data pack (`.zip` with `pack.mcmeta` and `data/`), installed into a world.
    DataPack,
    Other(String),
}

impl Kind {
    pub fn name(&self) -> &str {
        match self {
            Kind::Mod => "mod",
            Kind::NativeMod => "native-mod",
            Kind::Modpack => "modpack",
            Kind::ResourcePack => "resourcepack",
            Kind::Shader => "shader",
            Kind::ShaderPack => "shaderpack",
            Kind::DataPack => "datapack",
            Kind::Other(name) => name,
        }
    }

    /// The extension of its files; None for a kind this build doesn't know.
    pub fn extension(&self) -> Option<&'static str> {
        match self {
            Kind::Mod => Some("hmod"),
            Kind::NativeMod => Some("hmod"),
            Kind::Modpack => Some("hpack"),
            Kind::ResourcePack => Some("zip"),
            Kind::Shader => Some(horizon_shader_api::EXTENSION),
            Kind::ShaderPack | Kind::DataPack => Some("zip"),
            Kind::Other(_) => None,
        }
    }
}

impl From<String> for Kind {
    fn from(name: String) -> Kind {
        match name.as_str() {
            "mod" => Kind::Mod,
            "native-mod" => Kind::NativeMod,
            "modpack" => Kind::Modpack,
            "resourcepack" => Kind::ResourcePack,
            "shader" => Kind::Shader,
            "shaderpack" => Kind::ShaderPack,
            "datapack" => Kind::DataPack,
            _ => Kind::Other(name),
        }
    }
}

impl From<Kind> for String {
    fn from(kind: Kind) -> String {
        kind.name().to_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    /// The manifest's id, `[a-z0-9_]{1,64}`: unique across the index.
    pub id: String,
    pub kind: Kind,
    pub name: String,
    /// One line for lists.
    pub summary: String,
    /// Markdown, for the project's page.
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub authors: Vec<String>,
    /// The GitHub logins allowed to publish its updates.
    #[serde(default)]
    pub owners: Vec<String>,
    /// An SPDX expression.
    pub license: String,
    /// Where its source code is, `https://`.
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// From the kind's list ([`page::categories`]), at most 3.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    /// Free-form, lowercase, at most 10.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// `https://` addresses of PNG or JPEG images, in order, at most 8.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screenshots: Vec<String>,
    /// The author's minisign public key: every version must be signed with
    /// it. None: unsigned (the SHA-256 still pins the reviewed file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The primary project this package is grouped under as a companion
    /// ([`Index::companions_of`]): the packages of one experience (a data
    /// pack, a native mod, resources, a shader) keep their own ids, versions
    /// and installs, and the primary's card lists them. None: a primary
    /// project. An older reader ignores the field and lists each package
    /// on its own, so it comes without a new schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_of: Option<String>,
    /// Newest first.
    pub versions: Vec<Version>,
    /// Its files' downloads from their releases, all versions together:
    /// GitHub's counts, added by the registry's publish job (hourly).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub downloads: u64,
    /// The GitHub stars of its `source` repository, added by the registry's
    /// publish job (hourly); 0 when it has none or isn't on GitHub.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub stars: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Version {
    pub version: String,
    /// The day it was published, `YYYY-MM-DD`.
    #[serde(default)]
    pub published: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub changelog: String,
    /// A content mod's API line (`0.2`), from its manifest; a modpack's format (`1`).
    pub api: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    #[serde(default, skip_serializing_if = "Capabilities::is_empty")]
    pub capabilities: Capabilities,
    /// The Minecraft version it is for.
    pub game: String,
    /// A modpack's mods, as its manifest lists them (exact version and SHA-256 pins).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Requirement>,
    /// A mod or native mod's required manifest dependencies (unpinned, carrying the manifest's
    /// semver requirement). Stored separately from `requires` so older launchers that ignore
    /// unknown fields do not reject mods whose dependencies are backfilled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<Requirement>,
    /// Optional manifest ranges are informational. Never put them in `dependencies`:
    /// launchers predating this field install everything in that list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub optional_dependencies: Vec<Requirement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub native_binaries: Vec<NativeBinary>,
    /// Wasm compatibility metadata inspected from `mod.wasm` and optional `uses.json`; absent for
    /// content mods, non-mod projects, and older index entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm: Option<Wasm>,
    pub file: File,
}

/// Registry-produced metadata; signature acceptance belongs to the binary verifier.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeBinary {
    pub build: String,
    pub target: String,
    pub file: File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeBinaryAbsent;

/// The game this build is pinned to: what a new mod or release targets by default.
pub const PINNED_GAME: &str = horizon_core::version::VERSION_ID;

/// Historic exceptions for packs and mods without per-build compatibility evidence. Two
/// explicit pairs, never "anything older": 26.4 is the release just before 26.4.1 and uses the same
/// registries; 26.3 also carries over because 26.4 never shipped as a nightly, so 26.3 players move
/// straight to 26.4.1.
pub const PREVIOUS_GAMES: [(&str, &str); 2] = [("26.4", "26.4.1"), ("26.3", "26.4.1")];

pub fn previous_game(source: &str, target: &str) -> bool {
    PREVIOUS_GAMES
        .iter()
        .any(|&(from, to)| source == from && target == to)
}

/// Direction only. A release number never establishes API compatibility. Snapshots, custom
/// builds and ambiguous spellings need an exact match or an explicit migration.
pub fn earlier_release(source: &str, target: &str) -> bool {
    fn release(text: &str) -> Option<[u32; 3]> {
        fn component(s: &str) -> Option<u32> {
            if s.len() > 1 && s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            s.parse().ok()
        }
        let mut parts = text.split('.');
        let major = component(parts.next()?)?;
        let minor = component(parts.next()?)?;
        let patch = component(parts.next().unwrap_or("0"))?;
        (major > 0 && parts.next().is_none()).then_some([major, minor, patch])
    }
    matches!((release(source), release(target)), (Some(from), Some(to)) if from < to)
}

impl Version {
    /// The source pin of a current-format native release. A binary still needs an exact
    /// build and platform match. The registry stores both source revisions in `api`.
    pub fn native_pin(&self) -> Option<&str> {
        let (build, mixins) = self.api.strip_prefix("native-1/")?.split_once('/')?;
        (crate::manifest::revision(build) && crate::manifest::revision(mixins)).then_some(build)
    }

    /// Candidate for ordinary selection, including dependencies and automatic updates.
    /// Native source still needs the target SDK's fit verdict.
    pub fn targets(&self, kind: &Kind, game: &str) -> bool {
        if self.game == game {
            return true;
        }
        if !previous_game(&self.game, game) {
            return false;
        }
        match kind {
            Kind::Mod => self.api == crate::manifest::API,
            Kind::NativeMod
            | Kind::Shader
            | Kind::ShaderPack
            | Kind::ResourcePack
            | Kind::DataPack => true,
            Kind::Modpack | Kind::Other(_) => false,
        }
    }

    /// Candidate when the player confirms this exact release. Older mods additionally need
    /// the installer's verified package and SDK compatibility checks.
    pub fn targets_explicitly(&self, kind: &Kind, game: &str) -> bool {
        if self.targets(kind, game) {
            return true;
        }
        if !earlier_release(&self.game, game) {
            return false;
        }
        match kind {
            Kind::Mod => {
                self.api == crate::manifest::API
                    && self.wasm.as_ref().is_none_or(|wasm| {
                        wasm.sdk.as_deref().is_some_and(crate::manifest::revision)
                    })
            }
            Kind::NativeMod => self.native_pin().is_some(),
            _ => false,
        }
    }

    /// Exact lookup only. Absence lets the caller prepare from source.
    pub fn native_binary(
        &self,
        build: &str,
        target: &str,
    ) -> Result<&NativeBinary, NativeBinaryAbsent> {
        self.native_binaries
            .iter()
            .find(|b| b.build == build && b.target == target)
            .ok_or(NativeBinaryAbsent)
    }

    /// Required dependencies for this version: `dependencies` for mods/native mods when present,
    /// otherwise `requires` (pinned modpack mods or legacy entries).
    pub fn requirements(&self) -> &[Requirement] {
        if !self.dependencies.is_empty() {
            &self.dependencies
        } else {
            &self.requires
        }
    }

    /// Why this Wasm mod version is known incompatible with this Horizon, if it is.
    pub fn wasm_incompatible(&self) -> Option<WasmIncompatible> {
        self.wasm.as_ref().and_then(Wasm::incompatible)
    }
}

/// A version's capabilities as the index lists them. A name this build doesn't know (one an older
/// or a newer Horizon defined) is kept as written: that version is not installable, and the rest
/// of the index still loads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<String>", into = "Vec<String>")]
pub struct Capabilities {
    known: Vec<Capability>,
    unknown: Vec<String>,
}

impl Capabilities {
    /// The capabilities this build knows, in the index's order.
    pub fn known(&self) -> &[Capability] {
        &self.known
    }
    /// The names this build doesn't know, as the index wrote them.
    pub fn unknown(&self) -> &[String] {
        &self.unknown
    }
    pub fn is_empty(&self) -> bool {
        self.known.is_empty() && self.unknown.is_empty()
    }
    /// Why this build can't install a version with these capabilities, if it can't.
    pub fn unsupported(&self) -> Option<String> {
        (!self.unknown.is_empty()).then(|| {
            format!(
                "it asks for {}, which this Horizon doesn't have",
                self.unknown.join(", ")
            )
        })
    }
}

impl From<Vec<Capability>> for Capabilities {
    fn from(known: Vec<Capability>) -> Self {
        Self {
            known,
            unknown: Vec::new(),
        }
    }
}

impl From<Vec<String>> for Capabilities {
    fn from(names: Vec<String>) -> Self {
        let mut listed = Self::default();
        for name in names {
            match serde_json::from_value(serde_json::Value::String(name.clone())) {
                Ok(capability) => listed.known.push(capability),
                Err(_) => listed.unknown.push(name),
            }
        }
        listed
    }
}

impl From<Capabilities> for Vec<String> {
    fn from(listed: Capabilities) -> Self {
        let known = listed.known.iter().map(Capability::to_string);
        known.chain(listed.unknown).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requirement {
    pub id: String,
    /// The exact version named, with its file's hash. A mod or native mod's own
    /// requirement instead carries the manifest's version requirement here
    /// (empty for any version) and leaves `sha256` empty: it asks for a version
    /// satisfying it, not one particular file.
    pub version: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// Lowercase hex.
    pub sha256: String,
    /// The `.minisig` file's text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// A file taken down: by hash, or every version of `id` when `sha256` is
/// None. The launcher refuses to install it and turns installed copies off.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Revoked {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub reason: String,
    #[serde(default)]
    pub date: String,
}

/// How far a checked file is trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    /// Signed with the project's pinned key.
    Verified,
    /// The project has no key: only the hash pins it.
    Unsigned,
}

/// Cap the number of provisional choices, including retries, on conflicting graphs.
const MAX_WALK_STEPS: usize = 4096;

struct Walk<'a> {
    /// Versions chosen by the caller are fixed throughout the search.
    queued: Option<&'a HashMap<&'a str, &'a Version>>,
    /// Each reachable project contributes its requirements only once, even in a cycle.
    selected: HashMap<&'a str, &'a Version>,
}

/// Where to resume the pending requirements if a later edge rules out this release.
struct Choice<'a> {
    project: &'a Project,
    version: usize,
    cursor: usize,
    pending: usize,
}

/// Why a version's required dependencies cannot all be satisfied for a game/shader-API profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingDependency {
    /// Project id of the missing or unbuildable required dependency.
    pub id: String,
    /// Display name of the dependency when present in the index.
    pub name: Option<String>,
    /// Required version range (or exact version), empty when any version suffices.
    pub version: String,
    pub reason: DependencyFailure,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DependencyFailure {
    Unlisted,
    NotMod,
    NoMatch,
    /// The reason for withdrawing a matching file.
    TakenDown(String),
    /// Matching release that the caller's compatibility check rejected.
    Incompatible(String),
    /// Another requirement or pack pin already chose a different version.
    Conflict(String),
    NotInPack,
    SearchLimit,
}

impl Requirement {
    fn missing(&self, provider: Option<&Project>, reason: DependencyFailure) -> MissingDependency {
        MissingDependency {
            id: self.id.clone(),
            name: provider.map(|p| p.name.clone()),
            version: self.version.clone(),
            reason,
        }
    }

    fn accepts(&self, version: &str, hash: &str) -> bool {
        if !self.sha256.is_empty() {
            return self.version == version && self.sha256 == hash;
        }
        self.version.is_empty()
            || semver::VersionReq::parse(&self.version).is_ok_and(|req| {
                req == semver::VersionReq::STAR
                    || crate::dependencies::parse_version(version).is_ok_and(|v| req.matches(&v))
            })
    }
}

/// Read a test registry from disk or HTTPS without accepting a truncated prefix.
pub fn read_index_text(reader: impl Read) -> Result<String, String> {
    let mut text = String::new();
    reader
        .take(record::MAX_INDEX + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    validation::size(text.len())?;
    Ok(text)
}

impl Index {
    /// Parses an index and keeps what passes [`Index::check`]'s rules: an entry that breaks one
    /// is left out with its reason ([`Index::left_out`]). Invalid documents, newer schemas
    /// and indexes over the resource limits fail as a whole.
    pub fn parse(text: &str) -> Result<Index, String> {
        Self::parse_with(text, false, false)
    }

    /// [`Index::parse`] for a local test registry, whose files may be
    /// `file://` paths (trying a registry out before it is published).
    pub fn parse_local(text: &str) -> Result<Index, String> {
        Self::parse_with(text, true, false)
    }

    /// Keep otherwise valid releases with unavailable providers for display. Unlike
    /// [`Self::parse`], the caller must check dependencies before offering a release.
    /// Only a local test registry may allow `file://` URLs.
    pub fn parse_for_browser(text: &str, local_files: bool) -> Result<Index, String> {
        Self::parse_with(text, local_files, true)
    }

    fn parse_with(text: &str, local_files: bool, browse: bool) -> Result<Index, String> {
        validation::document(text)?;
        let decoded = serde_json::from_str::<Index>(text);
        let schema = match &decoded {
            Ok(index) => index.schema,
            // A newer schema may have changed the shape of any field. Recover its update
            // hint without parsing supported indexes twice.
            Err(_) => {
                #[derive(Deserialize)]
                struct Head {
                    schema: u32,
                }
                serde_json::from_str::<Head>(text)
                    .map_err(|e| format!("not a mod index: {e}"))?
                    .schema
            }
        };
        if schema > SCHEMA {
            return Err(format!(
                "the mod index is schema {schema}; this build reads {SCHEMA}: update Horizon"
            ));
        }
        let mut index = decoded.map_err(|e| format!("mod index: {e}"))?;
        validation::limits(&index)?;
        index.keep_valid(local_files, browse)?;
        Ok(index)
    }

    /// Every rule a reader relies on: unique valid ids, at least one
    /// version each, plain file names with the kind's extension, `https`
    /// URLs, hex hashes, keys and signatures that decode, and each
    /// modpack's mods present in the index with the same hash, and each
    /// companion package grouped under a primary project its owners also
    /// own ([`Project::companion_of`]).
    pub fn check(&self) -> Result<(), String> {
        self.check_with(false)
    }

    fn check_with(&self, local_files: bool) -> Result<(), String> {
        validation::limits(self)?;
        let mut projects = HashMap::with_capacity(self.projects.len());
        for p in &self.projects {
            if projects.insert(p.id.as_str(), p).is_some() {
                return Err(format!("{}: listed twice", p.id));
            }
            check_project(p)?;
            if p.versions.is_empty() {
                return Err(format!("{}: has no version", p.id));
            }
            let mut seen = HashSet::with_capacity(p.versions.len());
            for v in &p.versions {
                if !seen.insert(v.version.as_str()) {
                    return Err(format!("{} {}: empty or repeated version", p.id, v.version));
                }
                check_version(p, v, local_files)?;
            }
        }
        if let Some((_, reason)) = validation::dependency_errors(&self.projects)?.pop_first() {
            return Err(reason);
        }
        for p in &self.projects {
            if let Some(e) = companion_problem(&projects, p) {
                return Err(format!("{}: {e}", p.id));
            }
        }
        for r in &self.revoked {
            check_revoked(r)?;
        }
        Ok(())
    }

    /// What a reader keeps of an index that fails [`Index::check`]: each project, version and
    /// takedown that fails its own rule is left out with its reason ([`Index::left_out`]), and
    /// the rest loads. A modpack version whose mod was left out goes too, and so does a project
    /// left with no version. An id listed twice leaves out every project with that id. A
    /// companion link to a project that is gone, is itself a companion, or another
    /// publisher's is dropped instead: grouping is presentation, so the package
    /// stays installable on its own.
    fn keep_valid(&mut self, local_files: bool, browse: bool) -> Result<(), String> {
        let mut left_out = Vec::new();
        let mut listed = HashMap::<String, usize>::with_capacity(self.projects.len());
        for p in &self.projects {
            *listed.entry(p.id.clone()).or_default() += 1;
        }
        self.projects.retain(|p| {
            let reason = match listed[&p.id] {
                1 => check_project(p).err(),
                _ => Some(format!("{}: listed twice", p.id)),
            };
            if let Some(reason) = &reason {
                left_out.push(LeftOut::project(p, reason.clone()));
            }
            reason.is_none()
        });
        for p in &mut self.projects {
            let mut seen = HashSet::with_capacity(p.versions.len());
            for v in std::mem::take(&mut p.versions) {
                let checked = if seen.insert(v.version.clone()) {
                    check_version(p, &v, local_files)
                } else {
                    Err(format!("{} {}: empty or repeated version", p.id, v.version))
                };
                match checked {
                    Ok(()) => p.versions.push(v),
                    Err(reason) => left_out.push(LeftOut::version(&p.id, &v, reason)),
                }
            }
        }
        // Remove affected versions together, preserving the order of all survivors.
        let mut gone = validation::dependency_errors(&self.projects)?;
        for (i, p) in self.projects.iter_mut().enumerate() {
            // The browser can explain an absent provider, unlike a reader that
            // expects a closed graph. Still enforce the graph's work limits above.
            let explain = browse && matches!(p.kind, Kind::Mod | Kind::NativeMod | Kind::Modpack);
            let mut j = 0;
            p.versions.retain(|v| {
                let reason = gone.remove(&(i, j));
                j += 1;
                if let Some(reason) = reason {
                    // Retain unavailable edges, never malformed ranges or pins.
                    if explain
                        && (v.requires.is_empty() || v.dependencies.is_empty())
                        && v.requires.iter().all(|r| {
                            valid_id(&r.id)
                                && !r.version.trim().is_empty()
                                && hex64(&r.sha256).is_ok()
                        })
                        && v.dependencies.iter().all(|r| {
                            valid_id(&r.id)
                                && r.sha256.is_empty()
                                && (r.version.is_empty()
                                    || semver::VersionReq::parse(&r.version).is_ok())
                        })
                    {
                        return true;
                    }
                    left_out.push(LeftOut::version(&p.id, v, reason));
                    return false;
                }
                true
            });
        }
        self.projects.retain(|p| {
            if p.versions.is_empty() {
                let reason = format!("{}: has no version this Horizon can use", p.id);
                left_out.push(LeftOut::project(p, reason));
            }
            !p.versions.is_empty()
        });
        // Grouping is presentation only (see above): drop a link that no
        // longer names a primary project of the same publisher, judged
        // against the projects as they now stand, all at once.
        let projects: HashMap<_, _> = self.projects.iter().map(|p| (p.id.as_str(), p)).collect();
        let ungrouped: HashSet<String> = self
            .projects
            .iter()
            .filter(|p| companion_problem(&projects, p).is_some())
            .map(|p| p.id.clone())
            .collect();
        for p in &mut self.projects {
            if ungrouped.contains(&p.id) {
                p.companion_of = None;
            }
        }
        self.revoked.retain(|r| match check_revoked(r) {
            Ok(()) => true,
            Err(reason) => {
                left_out.push(LeftOut {
                    id: r.id.clone(),
                    version: None,
                    reason,
                });
                false
            }
        });
        self.left_out = left_out;
        Ok(())
    }

    /// Whether `v` of `project` itself passes game, capability, Wasm, shader-API, and revocation
    /// checks for `(game, served)`, ignoring its dependencies.
    fn version_own_installable_for(
        &self,
        project: &Project,
        v: &Version,
        game: &str,
        served: &[impl AsRef<str>],
    ) -> bool {
        v.targets(&project.kind, game)
            && v.capabilities.unknown().is_empty()
            && v.wasm_incompatible().is_none()
            && !needs_other_shader_api(project, v, served)
            && self.revoked(&project.id, &v.file.sha256).is_none()
    }

    /// The first required dependency of `v` that has no installable build for `game` (and this
    /// build's shader API), or `None` when every required dependency can be satisfied.
    pub fn missing_dependency(
        &self,
        project: &Project,
        v: &Version,
        game: &str,
    ) -> Option<MissingDependency> {
        self.missing_dependency_for(project, v, game, &[horizon_shader_api::API])
    }

    /// [`Index::missing_dependency`] for a game that serves the shader API lines `served`.
    pub fn missing_dependency_for(
        &self,
        project: &Project,
        v: &Version,
        game: &str,
        served: &[impl AsRef<str>],
    ) -> Option<MissingDependency> {
        self.missing_dependency_by(project, v, &|p, v| {
            self.version_own_installable_for(p, v, game, served)
        })
    }

    /// [`Index::missing_dependency`] where `fits` says whether a build itself can be installed,
    /// its dependencies aside: an installer passes the check it installs by, so that a listing
    /// never promises what it then refuses.
    pub fn missing_dependency_by(
        &self,
        project: &Project,
        v: &Version,
        fits: &dyn Fn(&Project, &Version) -> bool,
    ) -> Option<MissingDependency> {
        self.missing_dependency_with(project, v, fits, None)
    }

    /// Like [`Self::missing_dependency_by`], keeping versions the installer
    /// already queued. Check these before choosing a dependent's release.
    pub fn missing_dependency_with(
        &self,
        project: &Project,
        v: &Version,
        fits: &dyn Fn(&Project, &Version) -> bool,
        queued: Option<&HashMap<&str, &Version>>,
    ) -> Option<MissingDependency> {
        if project.kind == Kind::Modpack {
            return self.missing_pack_dependency(v, fits);
        }
        if !matches!(project.kind, Kind::Mod | Kind::NativeMod) || v.requirements().is_empty() {
            return None;
        }
        // Walk the whole selection before accepting a version. A later sibling can
        // narrow a range that an earlier one left wide open. Keep a trail of choices
        // and their appended requirements so a retry never changes a caller's pins.
        let mut walk = Walk {
            queued,
            selected: HashMap::from([(project.id.as_str(), v)]),
        };
        let mut pending: Vec<_> = v.requirements().iter().collect();
        let mut choices = Vec::new();
        let mut first_failure = None;
        let (mut cursor, mut start, mut steps) = (0, 0, 0);
        while let Some(&req) = pending.get(cursor) {
            match self.provider(req, start, &walk, fits) {
                Ok(None) => {}
                Ok(Some((dep, version))) => {
                    if steps == MAX_WALK_STEPS {
                        return Some(req.missing(Some(dep), DependencyFailure::SearchLimit));
                    }
                    steps += 1;
                    choices.push(Choice {
                        project: dep,
                        version,
                        cursor,
                        pending: pending.len(),
                    });
                    let release = &dep.versions[version];
                    walk.selected.insert(dep.id.as_str(), release);
                    pending.extend(release.requirements());
                }
                Err(reason) => {
                    first_failure.get_or_insert(reason);
                    loop {
                        let Some(previous) = choices.pop() else {
                            return first_failure;
                        };
                        let id = previous.project.id.as_str();
                        walk.selected.remove(id);
                        pending.truncate(previous.pending);
                        if previous.version + 1 < previous.project.versions.len()
                            && !queued.is_some_and(|pins| pins.contains_key(id))
                        {
                            cursor = previous.cursor;
                            start = previous.version + 1;
                            break;
                        }
                    }
                    continue;
                }
            }
            cursor += 1;
            start = 0;
        }
        None
    }

    /// A pack installs exactly its pins. A different published build cannot
    /// satisfy an edge between two members, nor can a mod the pack omits.
    fn missing_pack_dependency(
        &self,
        pack: &Version,
        fits: &dyn Fn(&Project, &Version) -> bool,
    ) -> Option<MissingDependency> {
        use DependencyFailure as Failure;
        let mut mods = HashMap::new();
        let mut requirements = Vec::<&Requirement>::new();
        for pin in &pack.requires {
            let Some(p) = self.project(&pin.id) else {
                return Some(self.unlisted(pin));
            };
            let Some(v) = p
                .versions
                .iter()
                .find(|v| v.version == pin.version && v.file.sha256 == pin.sha256)
            else {
                return Some(pin.missing(Some(p), Failure::NoMatch));
            };
            if !fits(p, v) {
                return Some(pin.missing(Some(p), self.refusal(p, v)));
            }
            // The launcher stages these files directly into the pack profile.
            // Data packs need a world, and nested packs need their own profile.
            match p.kind {
                Kind::Mod | Kind::NativeMod => {
                    mods.insert(pin.id.as_str(), (p, v));
                    requirements.extend(v.requirements());
                }
                Kind::Shader | Kind::ShaderPack | Kind::ResourcePack => {}
                Kind::DataPack | Kind::Modpack | Kind::Other(_) => {
                    return Some(pin.missing(Some(p), Failure::NotMod));
                }
            }
        }
        // Only a pinned mod can provide a required library.
        for r in requirements {
            let Some(&(dep, selected)) = mods.get(r.id.as_str()) else {
                return Some(match self.project(&r.id) {
                    Some(dep) => r.missing(Some(dep), Failure::NotInPack),
                    None => self.unlisted(r),
                });
            };
            if !r.accepts(&selected.version, &selected.file.sha256) {
                return Some(r.missing(Some(dep), Failure::Conflict(selected.version.clone())));
            }
        }
        None
    }

    fn unlisted(&self, r: &Requirement) -> MissingDependency {
        let reason = match self.revoked(&r.id, &r.sha256) {
            Some(taken) => DependencyFailure::TakenDown(taken.reason.clone()),
            None => DependencyFailure::Unlisted,
        };
        r.missing(None, reason)
    }

    fn refusal(&self, p: &Project, v: &Version) -> DependencyFailure {
        match self.revoked(&p.id, &v.file.sha256) {
            Some(r) => DependencyFailure::TakenDown(r.reason.clone()),
            None => DependencyFailure::Incompatible(v.version.clone()),
        }
    }

    /// The next matching release, or no new choice when this edge is already satisfied.
    fn provider<'a>(
        &'a self,
        r: &Requirement,
        start: usize,
        walk: &Walk<'_>,
        fits: &dyn Fn(&Project, &Version) -> bool,
    ) -> Result<Option<(&'a Project, usize)>, MissingDependency> {
        use DependencyFailure as Failure;
        let Some(dep) = self.project(&r.id) else {
            return Err(self.unlisted(r));
        };
        if !matches!(dep.kind, Kind::Mod | Kind::NativeMod) {
            return Err(r.missing(Some(dep), Failure::NotMod));
        }
        let id = dep.id.as_str();
        let fixed = walk.queued.and_then(|pins| pins.get(id));
        if let Some(selected) = walk.selected.get(id).or(fixed) {
            if !r.accepts(&selected.version, &selected.file.sha256) {
                return Err(r.missing(Some(dep), Failure::Conflict(selected.version.clone())));
            }
            if walk.selected.contains_key(id) {
                return Ok(None);
            }
        }
        let range = if r.sha256.is_empty() && !r.version.is_empty() {
            let req = semver::VersionReq::parse(&r.version)
                .map_err(|_| r.missing(Some(dep), Failure::NoMatch))?;
            (req != semver::VersionReq::STAR).then_some(req)
        } else {
            None
        };
        let mut refused = None;
        for (i, w) in dep.versions.iter().enumerate().skip(start) {
            if fixed.is_some_and(|pin| pin.version != w.version || pin.file.sha256 != w.file.sha256)
                || (!r.sha256.is_empty() && !r.accepts(&w.version, &w.file.sha256))
                || range.as_ref().is_some_and(|req| {
                    !crate::dependencies::parse_version(&w.version)
                        .is_ok_and(|ver| req.matches(&ver))
                })
            {
                continue;
            }
            if fits(dep, w) {
                return Ok(Some((dep, i)));
            }
            refused.get_or_insert(w);
        }
        let reason = refused.map_or(Failure::NoMatch, |v| self.refusal(dep, v));
        Err(r.missing(Some(dep), reason))
    }

    /// A project's newest version for Minecraft `game` that wasn't taken down, asks for no
    /// capability this build doesn't know, and has installable required dependencies; a shader
    /// pack's, for this build's shader API.
    pub fn installable<'a>(&self, project: &'a Project, game: &str) -> Option<&'a Version> {
        self.installable_for(project, game, &[horizon_shader_api::API])
    }

    /// [`Index::installable`] for a game that serves the shader API lines `served`
    /// ([`needs_other_shader_api`]): what a launcher asks for the game it installed.
    pub fn installable_for<'a>(
        &self,
        project: &'a Project,
        game: &str,
        served: &[impl AsRef<str>],
    ) -> Option<&'a Version> {
        project.versions.iter().find(|v| {
            self.version_own_installable_for(project, v, game, served)
                && self
                    .missing_dependency_for(project, v, game, served)
                    .is_none()
        })
    }
    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// The primary project `p` is grouped under: itself when it has no
    /// companion link, or when the link names no primary project in this
    /// index ([`Index::parse`] drops such links; a hand-built index may
    /// still carry one).
    pub fn primary_project<'a>(&'a self, p: &'a Project) -> &'a Project {
        p.companion_of
            .as_deref()
            .and_then(|id| self.project(id))
            .filter(|primary| primary.companion_of.is_none())
            .unwrap_or(p)
    }

    /// The companion packages grouped under the primary project `primary_id`,
    /// in the index's order; empty when `primary_id` is no primary project
    /// here. Each keeps its own id, versions and installs: grouping only
    /// changes which cards a reader shows.
    pub fn companions_of<'a>(&'a self, primary_id: &str) -> Vec<&'a Project> {
        match self.project(primary_id) {
            Some(primary) if primary.companion_of.is_none() => self
                .projects
                .iter()
                .filter(|p| p.companion_of.as_deref() == Some(primary_id))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The group `p` belongs to: its primary project first, then its
    /// companion packages in the index's order.
    pub fn group_of<'a>(&'a self, p: &'a Project) -> Vec<&'a Project> {
        let primary = self.primary_project(p);
        let mut group = vec![primary];
        group.extend(self.companions_of(primary.id.as_str()));
        group
    }

    /// Why the file of `id` with this hash was taken down, if it was.
    pub fn revoked(&self, id: &str, sha256: &str) -> Option<&Revoked> {
        self.revoked.iter().find(|r| {
            r.id == id
                && r.sha256
                    .as_ref()
                    .is_none_or(|h| h.eq_ignore_ascii_case(sha256))
        })
    }
}

/// Whether two projects share a publisher: a GitHub login both list as an
/// owner (logins are case-insensitive). The index carries no owner ids, so
/// this is the control a reader can check; the registry's review checks
/// the accounts themselves when a group changes.
fn same_publisher(a: &Project, b: &Project) -> bool {
    a.owners
        .iter()
        .any(|o| b.owners.iter().any(|p| o.eq_ignore_ascii_case(p)))
}

/// Why `p`'s companion link is no good in `index`, if it is: the primary
/// must be another project in the index, must itself be a primary (no
/// chains, so no cycles), and the two must share a publisher.
fn companion_problem(projects: &HashMap<&str, &Project>, p: &Project) -> Option<String> {
    let primary_id = p.companion_of.as_ref()?;
    if !valid_id(primary_id) {
        return Some(format!("companion_of {primary_id:?} is not a project id"));
    }
    if primary_id == &p.id {
        return Some("companion_of is its own id".to_string());
    }
    let Some(primary) = projects.get(primary_id.as_str()) else {
        return Some(format!("companion_of {primary_id} is not in the index"));
    };
    if primary.companion_of.is_some() {
        return Some(format!(
            "companion_of {primary_id} is itself a companion package"
        ));
    }
    if !same_publisher(p, primary) {
        return Some(format!(
            "companion_of {primary_id} does not share an owner with it"
        ));
    }
    None
}

/// A project's own fields: a valid id, a name and a licence, `https` addresses and a key that
/// decodes.
fn check_project(p: &Project) -> Result<(), String> {
    let at = |e: String| format!("{}: {e}", p.id);
    if !valid_id(&p.id) {
        return Err(format!("project id {:?} is not [a-z0-9_]{{1,64}}", p.id));
    }
    if p.versions.len() > 2048 || p.authors.len() > 64 || p.owners.len() > 64 {
        return Err(at("too many versions, authors or owners".into()));
    }
    if p.name.trim().is_empty() || p.license.trim().is_empty() {
        return Err(at("needs a name and a licence".into()));
    }
    https(&p.source).map_err(at)?;
    if let Some(icon) = &p.icon {
        https(icon).map_err(at)?;
    }
    if p.screenshots.len() > page::MAX_SCREENSHOTS {
        return Err(at(format!(
            "{} screenshots, at most {}",
            p.screenshots.len(),
            page::MAX_SCREENSHOTS
        )));
    }
    for s in &p.screenshots {
        https(s).map_err(at)?;
    }
    if let Some(key) = &p.key {
        minisign_verify::PublicKey::from_base64(key.trim()).map_err(|e| at(format!("key: {e}")))?;
    }
    Ok(())
}

/// A version's own rules: a name, valid native binaries, a plain file name with the kind's
/// extension, an `https` address, a hex hash, a size in bounds and a signature as the project's
/// key asks.
fn check_version(p: &Project, v: &Version, local_files: bool) -> Result<(), String> {
    let at = |e: String| format!("{} {}: {e}", p.id, v.version);
    if v.version.trim().is_empty() {
        return Err(at("empty or repeated version".into()));
    }
    if v.requires.len() + v.dependencies.len() + v.optional_dependencies.len() > 1024 {
        return Err(at("too many requirements".into()));
    }
    if v.version.len() > 256
        || v.requires
            .iter()
            .chain(&v.dependencies)
            .chain(&v.optional_dependencies)
            .any(|r| r.id.len() > 256 || r.version.len() > 256 || r.sha256.len() > 256)
    {
        return Err(at("version or requirement field exceeds 256 bytes".into()));
    }
    if !v.optional_dependencies.is_empty() {
        let mut ids: HashSet<_> = v.requirements().iter().map(|r| &r.id).collect();
        for r in &v.optional_dependencies {
            if !matches!(p.kind, Kind::Mod | Kind::NativeMod)
                || !valid_id(&r.id)
                || !ids.insert(&r.id)
                || !r.sha256.is_empty()
                || (!r.version.is_empty() && semver::VersionReq::parse(&r.version).is_err())
            {
                return Err(at(format!("invalid optional dependency {}", r.id)));
            }
        }
    }
    let mut pairs = std::collections::HashSet::new();
    for b in &v.native_binaries {
        if b.build.len() > MAX_NATIVE_BUILD
            || b.build.bytes().any(|c| c.is_ascii_control())
            || b.build.is_empty()
            || b.build.trim() != b.build
            || b.target.split('-').count() < 3
            || !b
                .target
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_.".contains(&c))
            || b.target.split('-').any(str::is_empty)
        {
            return Err(at("invalid native build or canonical target triple".into()));
        }
        if !pairs.insert((&b.build, &b.target)) {
            return Err(at("duplicate native build and target".into()));
        }
        let f = &b.file;
        if !plain_name(&f.name) || f.size == 0 || f.size > MAX_FILE {
            return Err(at("invalid native binary file".into()));
        }
        if !(local_files && f.url.starts_with("file:///")) {
            https(&f.url).map_err(at)?;
        }
        hex64(&f.sha256).map_err(at)?;
        let signature = f
            .signature
            .as_deref()
            .ok_or_else(|| at("native binary needs a signature".into()))?;
        minisign_verify::Signature::decode(signature)
            .map_err(|e| at(format!("native signature: {e}")))?;
    }
    if let Some(wasm) = &v.wasm {
        wasm::check(wasm).map_err(at)?;
    }
    let f = &v.file;
    let extension_ok = p
        .kind
        .extension()
        .is_none_or(|e| f.name.ends_with(&format!(".{e}")));
    if !plain_name(&f.name) || !extension_ok {
        return Err(at(format!(
            "{:?} is not a plain file name for a {}",
            f.name,
            p.kind.name()
        )));
    }
    if !(local_files && f.url.starts_with("file:///")) {
        https(&f.url).map_err(at)?;
    }
    hex64(&f.sha256).map_err(at)?;
    if f.size == 0 || f.size > MAX_FILE {
        return Err(at(format!(
            "size {} is not 1 byte to {} MiB",
            f.size,
            MAX_FILE >> 20
        )));
    }
    match (&p.key, &f.signature) {
        (Some(_), None) => {
            return Err(at("unsigned, but the project has a key".into()));
        }
        (None, Some(_)) => return Err(at("signed, but the project has no key".into())),
        (Some(_), Some(sig)) => {
            minisign_verify::Signature::decode(sig).map_err(|e| at(format!("signature: {e}")))?;
        }
        (None, None) => {}
    }
    Ok(())
}

/// A takedown's hash, when it names one, is hex.
fn check_revoked(r: &Revoked) -> Result<(), String> {
    match &r.sha256 {
        Some(h) => hex64(h).map_err(|e| format!("revoked {}: {e}", r.id)),
        None => Ok(()),
    }
}

/// `[a-z0-9_]{1,64}`, the manifests' id rule.
pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn https(url: &str) -> Result<(), String> {
    match url.strip_prefix("https://") {
        Some(rest) if !rest.is_empty() && !url.chars().any(char::is_whitespace) => Ok(()),
        _ => Err(format!("{url:?} is not an https:// address")),
    }
}

fn hex64(h: &str) -> Result<(), String> {
    if h.len() == 64
        && h.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(format!("{h:?} is not a lowercase hex SHA-256"))
    }
}

/// One plain file name: no folder, no hidden file, nothing a file system
/// reads as something else.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}

/// The SHA-256 of a file, lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Checks a minisign signature (`.minisig` text) of `path` against `key`.
pub fn verify_signature(key: &str, signature: &str, path: &Path) -> Result<(), String> {
    let key =
        minisign_verify::PublicKey::from_base64(key.trim()).map_err(|e| format!("key: {e}"))?;
    let sig =
        minisign_verify::Signature::decode(signature).map_err(|e| format!("signature: {e}"))?;
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut verifier = key
        .verify_stream(&sig)
        .map_err(|e| format!("signature: {e}"))?;
    let mut reader = std::io::BufReader::new(file);
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        verifier.update(&buf[..n]);
    }
    verifier
        .finalize()
        .map_err(|_| "the signature doesn't match the project's key".to_string())
}

/// Checks the file at `path` against its entry before it is installed:
/// size, SHA-256, revocation, signature, and that its manifest says what the
/// index says (id, version, API, side, capabilities; a modpack's mods).
pub fn check_file(
    index: &Index,
    project: &Project,
    version: &Version,
    path: &Path,
) -> Result<Trust, String> {
    check_file_for(index, project, version, path, &[horizon_shader_api::API])
}

/// [`check_file`] for a game that serves the shader API lines `served`. A shader pack made for
/// one of them that this build doesn't serve can't go through this build's check
/// (`horizon_shader_api::check` reads its own line only): it keeps every check of the file and
/// of what its manifest declares, and the game that serves the line checks the rest when it
/// loads the pack.
pub fn check_file_for(
    index: &Index,
    project: &Project,
    version: &Version,
    path: &Path,
    served: &[impl AsRef<str>],
) -> Result<Trust, String> {
    let size = std::fs::metadata(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .len();
    if size != version.file.size {
        return Err(format!(
            "{} bytes, the index lists {}",
            size, version.file.size
        ));
    }
    let hash = sha256_file(path)?;
    if hash != version.file.sha256 {
        return Err("its SHA-256 isn't the one the index lists: nothing was installed".into());
    }
    if let Some(r) = index.revoked(&project.id, &hash) {
        return Err(format!("{} was taken down: {}", project.name, r.reason));
    }
    let trust = match (&project.key, &version.file.signature) {
        (Some(key), Some(sig)) => {
            verify_signature(key, sig, path)?;
            Trust::Verified
        }
        (None, None) => Trust::Unsigned,
        _ => return Err("its signature and the project's key don't go together".into()),
    };
    if matches!(project.kind, Kind::Other(_)) {
        return Err(format!(
            "this Horizon can't install a {} yet",
            project.kind.name()
        ));
    }
    let another_builds = project.kind == Kind::Shader
        && version.api != horizon_shader_api::API
        && served.iter().any(|line| line.as_ref() == version.api);
    let facts = if another_builds {
        let declared = horizon_shader_api::Pack::declared(path)?;
        Facts {
            id: Some(declared.id),
            version: Some(declared.version),
            api: declared.api,
            ..Facts::default()
        }
    } else {
        inspect(&project.kind, path)?
    };
    facts.matches(project, version)?;
    Ok(trust)
}

/// Whether version `v` of `project` is a Horizon shader pack made for a shader API line that
/// is none of `served`, the lines a game serves: that game refuses its manifest.
pub fn needs_other_shader_api(project: &Project, v: &Version, served: &[impl AsRef<str>]) -> bool {
    project.kind == Kind::Shader && !served.iter().any(|line| line.as_ref() == v.api)
}

/// What a file says about itself, read by its kind's own check
/// ([`inspect`]). The registry's CI writes these into the index; the
/// launcher compares them with the index before it installs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// A mod's or a modpack's manifest id; None for a resource pack.
    pub id: Option<String>,
    pub version: Option<String>,
    /// A mod's API line, a modpack's format, a resource pack's pack format.
    pub api: String,
    pub side: Option<Side>,
    /// In the manifest's order.
    pub capabilities: Vec<Capability>,
    /// The Minecraft version, when the file names one (a modpack does).
    pub game: Option<String>,
    pub requires: Vec<Requirement>,
    /// Required (non-optional) dependencies from a mod's `horizon-mod.toml`.
    pub dependencies: Vec<Requirement>,
    /// Optional dependencies, in the same format as `dependencies`.
    pub optional_dependencies: Vec<Requirement>,
    /// The licence the bundle's own manifest declares; empty when it declares none (a
    /// modpack or a zip pack declares none, so there the registry entry's licence is the
    /// declared one: [`license_notice_warning`] takes whichever the caller has).
    pub license: String,
    /// Original Java jars the mod layers, in manifest order.
    pub jars: Vec<crate::manifest::JarRef>,
    /// Wasm compatibility metadata inspected from `mod.wasm` (and `uses.json` when present);
    /// `None` for non-Wasm packages.
    pub wasm: Option<Wasm>,
}

impl Facts {
    /// Whether the file is the one `version` of `project` describes.
    pub fn matches(&self, project: &Project, version: &Version) -> Result<(), String> {
        let (mut caps, mut listed) = (
            self.capabilities.clone(),
            version.capabilities.known().to_vec(),
        );
        caps.sort();
        listed.sort();
        let deps_differ = if matches!(project.kind, Kind::Mod | Kind::NativeMod) {
            // Older indexes lack one or both lists. A release carrying optional
            // metadata was inspected with both lists, so verify both in full.
            if !version.optional_dependencies.is_empty() {
                self.optional_dependencies != version.optional_dependencies
                    || self.dependencies != version.dependencies
            } else if version.dependencies.is_empty() {
                false
            } else {
                let mut ids: Vec<_> = version.dependencies.iter().map(|r| &r.id).collect();
                ids.sort_unstable();
                self.dependencies.iter().map(|r| &r.id).ne(ids)
            }
        } else {
            self.requires != version.requires
        };
        let differs = self.id.as_ref().is_some_and(|id| *id != project.id)
            || self.version.as_ref().is_some_and(|v| *v != version.version)
            || self.api != version.api
            || self.side != version.side
            || caps != listed
            || !version.capabilities.unknown().is_empty()
            || self.game.as_ref().is_some_and(|g| *g != version.game)
            || deps_differ
            || !wasm::matches(self.wasm.as_ref(), version.wasm.as_ref());
        if !differs {
            return Ok(());
        }
        Err(match project.kind {
            Kind::Mod => format!(
                "its horizon-mod.toml ({} {}, API {}, {:?}, {}) isn't what the index lists",
                self.id.as_deref().unwrap_or("?"),
                self.version.as_deref().unwrap_or("?"),
                self.api,
                self.side,
                names(&self.capabilities)
            ),
            Kind::Modpack => format!("its {} isn't what the index lists", modpack::MANIFEST),
            Kind::Shader => format!(
                "its {} ({} {}, shader API {}) isn't what the index lists",
                horizon_shader_api::MANIFEST,
                self.id.as_deref().unwrap_or("?"),
                self.version.as_deref().unwrap_or("?"),
                self.api
            ),
            _ => format!("its pack format {} isn't what the index lists", self.api),
        })
    }
}

/// Required and optional manifest ranges, each in sorted key order, without file pins.
fn manifest_requirements(
    manifest: &crate::manifest::Manifest,
) -> (Vec<Requirement>, Vec<Requirement>) {
    use crate::manifest::Dependency;
    let (mut required, mut optional) = (Vec::new(), Vec::new());
    for (id, dep) in &manifest.dependencies {
        let (version, is_optional) = match dep {
            Dependency::Version(version) => (version, false),
            Dependency::Detailed(details) => (&details.version, details.optional),
        };
        let list = if is_optional {
            &mut optional
        } else {
            &mut required
        };
        list.push(Requirement {
            id: id.clone(),
            version: version.to_string(),
            sha256: String::new(),
        });
    }
    (required, optional)
}

/// Reads and checks a file as its kind: a mod's manifest and content, a
/// modpack's manifest and overrides, a resource pack's `pack.mcmeta` and
/// paths, a shader pack's `horizon_shader_api::check` (the game's own). Kinds
/// this build doesn't know are refused: their checks come with their formats.
pub fn inspect(kind: &Kind, path: &Path) -> Result<Facts, String> {
    match kind {
        Kind::NativeMod => {
            let bundle = native::Bundle::read(path)?;
            crate::Content::read(path, &bundle.manifest)?;
            let mut facts = bundle.facts();
            facts.license.clone_from(&bundle.manifest.license);
            Ok(facts)
        }
        Kind::Mod => {
            let package = Package::read(path)?;
            if package.is_native() {
                return Err("it has native code: it is a native-mod".into());
            }
            let wasm = wasm::inspect(&package, path)?;
            let m = package.manifest;
            crate::Content::read(path, &m)?;
            let (dependencies, optional_dependencies) = manifest_requirements(&m);
            Ok(Facts {
                capabilities: m.capabilities,
                id: Some(m.id),
                version: Some(m.version),
                api: m.api,
                side: Some(m.side),
                license: m.license,
                dependencies,
                optional_dependencies,
                jars: m.jar,
                wasm,
                ..Facts::default()
            })
        }
        Kind::Modpack => {
            let m = Modpack::read(path)?.manifest;
            Ok(Facts {
                requires: m.mods.iter().map(modpack::PackMod::requirement).collect(),
                id: Some(m.id),
                version: Some(m.version),
                api: m.format.to_string(),
                game: Some(m.game),
                ..Facts::default()
            })
        }
        Kind::ResourcePack => Ok(Facts {
            api: check_resource_pack(path)?,
            ..Facts::default()
        }),
        Kind::Shader => {
            let pack = horizon_shader_api::Pack::read(path)?;
            if let Err(problems) = horizon_shader_api::check(&pack) {
                let lines: Vec<String> = problems.iter().map(ToString::to_string).collect();
                return Err(format!(
                    "the shader pack fails its check:\n{}",
                    lines.join("\n")
                ));
            }
            let m = pack.manifest;
            Ok(Facts {
                id: Some(m.id),
                version: Some(m.version),
                api: horizon_shader_api::API.to_owned(),
                license: m.license.unwrap_or_default(),
                ..Facts::default()
            })
        }
        Kind::ShaderPack => Ok(Facts {
            api: check_shader_folder_pack(path)?,
            ..Facts::default()
        }),
        Kind::DataPack => Ok(Facts {
            api: check_data_pack(path)?,
            ..Facts::default()
        }),
        Kind::Other(name) => Err(format!("this Horizon can't read a {name} yet")),
    }
}

/// SPDX ids of licences that require their notice in every copy of the work (the registry
/// rule of horizon-rust/horizon-mods#219), so a bundle under one must carry the text itself.
const NOTICE_LICENSES: [&str; 6] = [
    "MIT",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "Apache-2.0",
    "ISC",
    "zlib",
];
/// At most this much of one file is read while looking for a licence text: a notice sits in
/// a header or a text file, not megabytes in.
const MAX_NOTICE_FILE: usize = 1 << 20;
/// At most this much of a bundle in all.
const MAX_NOTICE_SCAN: u64 = 16 << 20;

/// The warning for a bundle under a licence that requires its notice in copies when the
/// bundle at `path` has none: no `LICENSE*`, `COPYING*` or `NOTICE*` file, and no text or
/// source file containing the licence's text. `license` is the declared SPDX expression,
/// from the bundle's manifest or from its registry entry, whichever the caller has; an
/// expression that names none of [`NOTICE_LICENSES`] (a copyleft licence, or none declared)
/// never warns. A bundle that isn't a plain zip doesn't warn either.
pub fn license_notice_warning(license: &str, path: &Path) -> Option<String> {
    let license = license.trim();
    let licences = notice_licenses(license);
    if licences.is_empty() {
        return None;
    }
    let (mut zip, names) = plain_zip(path).ok()?;
    if names.iter().any(|name| notice_file(name)) {
        return None;
    }
    let mut scanned = 0u64;
    for i in 0..zip.len() {
        if scanned > MAX_NOTICE_SCAN {
            break;
        }
        let Ok(mut entry) = zip.by_index(i) else {
            continue;
        };
        // A binary asset is skipped before it costs any of the scan budget.
        if entry.is_dir() || names.get(i).is_some_and(|name| binary_file(name)) {
            continue;
        }
        let mut bytes = Vec::new();
        if (&mut entry)
            .take(MAX_NOTICE_FILE as u64 + 1)
            .read_to_end(&mut bytes)
            .is_err()
        {
            continue;
        }
        scanned += bytes.len() as u64;
        let bytes = &bytes[..bytes.len().min(MAX_NOTICE_FILE)];
        if bytes.contains(&0) {
            continue;
        }
        if notice_text(&String::from_utf8_lossy(bytes), &licences) {
            return None;
        }
    }
    Some(format!(
        "warning: the {license} licence requires its notice in copies, but the bundle has \
         no LICENSE, COPYING or NOTICE file and no file with the licence text; add the \
         notice to the bundle"
    ))
}

/// The [`NOTICE_LICENSES`] an SPDX expression names, in the order it names them: `MIT OR
/// Apache-2.0` names both, `GPL-3.0-only` neither. Matching is case-insensitive, and a
/// trailing `+` still names the licence.
fn notice_licenses(license: &str) -> Vec<&'static str> {
    let mut found: Vec<&'static str> = Vec::new();
    for token in
        license.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+')))
    {
        let token = token.trim_end_matches('+');
        if let Some(id) = NOTICE_LICENSES
            .iter()
            .find(|id| id.eq_ignore_ascii_case(token))
            && !found.contains(id)
        {
            found.push(id);
        }
    }
    found
}

/// File extensions that never hold a licence notice: an asset that happens to start with
/// a notice word is neither the notice nor worth scanning (it costs none of the scan
/// budget in [`license_notice_warning`] either).
const BINARY_EXTENSIONS: [&str; 9] = [
    "png", "ogg", "wav", "wasm", "so", "dll", "dylib", "class", "jar",
];

/// Whether `name`'s last part has a [`BINARY_EXTENSIONS`] extension.
fn binary_file(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.rsplit_once('.').is_some_and(|(_, ext)| {
        BINARY_EXTENSIONS
            .iter()
            .any(|b| b.eq_ignore_ascii_case(ext))
    })
}

/// Whether `name` is a licence notice file, by its last part: exactly `LICENSE`,
/// `COPYING` or `NOTICE`, that word followed by `.` or `-` (`LICENSE.md`, `LICENSE-MIT`),
/// or by `_` and a shouting suffix (`LICENSE_MIT`). A lookalike asset name
/// (`license_plate.png`, `notice_board.json`) is not, and neither is a binary file
/// (`LICENSE.png`).
fn notice_file(name: &str) -> bool {
    if binary_file(name) {
        return false;
    }
    let base = name.rsplit('/').next().unwrap_or(name);
    ["LICENSE", "COPYING", "NOTICE"].iter().any(|word| {
        let Some(head) = base.get(..word.len()) else {
            return false;
        };
        if !head.eq_ignore_ascii_case(word) {
            return false;
        }
        match base[word.len()..].chars().next() {
            None | Some('.' | '-') => true,
            Some('_') => {
                let suffix = base[word.len() + 1..].split('.').next().unwrap_or("");
                !suffix.is_empty() && !suffix.bytes().any(|b| b.is_ascii_lowercase())
            }
            Some(_) => false,
        }
    })
}

/// Whether `text` holds the operative words of one of `licences`: the permission paragraph
/// of the MIT licence, the first condition of the BSD licences, and what the Apache-2.0,
/// ISC and zlib texts say that no other text does. A mere licence name or identifier
/// (`license = "MIT"`, an SPDX header) is not the notice.
fn notice_text(text: &str, licences: &[&str]) -> bool {
    let text = squashed(text);
    licences
        .iter()
        .flat_map(|&id| notice_markers(id))
        .any(|marker| text.contains(marker))
}

/// The words of `id`'s text that mark it, squashed as [`squashed`] squashes.
fn notice_markers(id: &str) -> &'static [&'static str] {
    match id {
        "MIT" => &["permissionisherebygrantedfreeofcharge"],
        "BSD-2-Clause" | "BSD-3-Clause" => &["redistributionanduseinsourceandbinaryforms"],
        "Apache-2.0" => &["apachelicenseversion20", "licensedundertheapachelicense"],
        "ISC" => &[
            "withorwithoutfeeisherebygranted",
            "permissiontousecopymodifyandordistributethissoftware",
        ],
        // Not the bare "software is provided as-is": the MIT and ISC texts open their
        // warranty the same way, so only the zlib wording of the whole sentence counts.
        "zlib" => &[
            "thissoftwareisprovidedasiswithoutanyexpressorimpliedwarranty",
            "originofthissoftwaremustnotbemisrepresented",
        ],
        _ => &[],
    }
}

/// `text` lowercased with everything but letters and digits gone, so a notice wrapped in
/// comment marks and lines still matches whole.
fn squashed(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// A resource pack: a zip with `pack.mcmeta` at its root holding a `pack`
/// object, and only plain paths. Returns its pack format (`pack_format`, or
/// `min_format` in newer packs), empty when it names none.
fn check_resource_pack(path: &Path) -> Result<String, String> {
    let (mut zip, _) = plain_zip(path)?;
    pack_format(&mut zip)
}

/// A zip whose paths are all plain, and those paths.
fn plain_zip(path: &Path) -> Result<(zip::ZipArchive<std::fs::File>, Vec<String>), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut names = Vec::with_capacity(zip.len());
    for i in 0..zip.len() {
        let name = zip
            .by_index_raw(i)
            .map_err(|e| e.to_string())?
            .name()
            .map_err(|e| e.to_string())?
            .into_owned();
        if name.starts_with('/') || name.split('/').any(|part| part == "..") || name.contains('\\')
        {
            return Err(format!("{name:?} is not a plain path"));
        }
        names.push(name);
    }
    Ok((zip, names))
}

/// A data pack: a resource pack's rules, and a `data/` folder at the root.
fn check_data_pack(path: &Path) -> Result<String, String> {
    let (mut zip, names) = plain_zip(path)?;
    if !names.iter().any(|n| n.starts_with("data/")) {
        return Err("no data/ folder at the zip's root: not a data pack".into());
    }
    pack_format(&mut zip)
}

/// A `shaders/`-folder shader pack: plain paths and a `shaders/` folder at the root. Its format
/// has no version of its own: the facts' `api` is empty.
fn check_shader_folder_pack(path: &Path) -> Result<String, String> {
    let (_, names) = plain_zip(path)?;
    if !names.iter().any(|n| n.starts_with("shaders/")) {
        return Err("no shaders/ folder at the zip's root: not a shader pack".into());
    }
    Ok(String::new())
}

/// What a zip's file is, by its content: a `shaders/` folder makes a shader pack, a `data/` folder
/// without `assets/` a data pack, anything else a resource pack (checked as one).
pub fn zip_kind(path: &Path) -> Kind {
    let Ok((_, names)) = plain_zip(path) else {
        return Kind::ResourcePack;
    };
    let root = |dir: &str| names.iter().any(|n| n.starts_with(dir));
    if root("shaders/") {
        Kind::ShaderPack
    } else if root("data/") && !root("assets/") {
        Kind::DataPack
    } else {
        Kind::ResourcePack
    }
}

/// `pack.mcmeta`'s pack format (`pack_format`, or `min_format` in newer packs), empty when it
/// names none; refused when it has no `pack` object.
fn pack_format(zip: &mut zip::ZipArchive<std::fs::File>) -> Result<String, String> {
    let entry = zip
        .by_name("pack.mcmeta")
        .map_err(|_| "pack.mcmeta: missing".to_string())?;
    let meta = crate::manifest::read_bounded_text(entry, "pack.mcmeta", 1 << 20)?;
    let json: serde_json::Value =
        serde_json::from_str(&meta).map_err(|e| format!("pack.mcmeta: {e}"))?;
    let pack = &json["pack"];
    if !pack.is_object() {
        return Err("pack.mcmeta: no \"pack\" object".into());
    }
    let format = [&pack["pack_format"], &pack["min_format"]]
        .into_iter()
        .find(|f| !f.is_null())
        .map(|f| match f {
            serde_json::Value::Array(parts) => parts
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("."),
            other => other.to_string(),
        })
        .unwrap_or_default();
    Ok(format)
}

/// The kinds the registry takes submissions for; other kinds wait for their
/// formats.
pub fn open(kind: &Kind) -> Result<(), String> {
    match kind {
        Kind::Mod
        | Kind::NativeMod
        | Kind::Modpack
        | Kind::ResourcePack
        | Kind::Shader
        | Kind::ShaderPack
        | Kind::DataPack => Ok(()),
        Kind::Other(name) => Err(format!("the registry doesn't take {name} yet")),
    }
}

fn names(caps: &[Capability]) -> String {
    let names: Vec<String> = caps.iter().map(ToString::to_string).collect();
    format!("[{}]", names.join(", "))
}

pub mod native;
pub mod page;
pub mod record;
pub mod registry;
mod validation;
mod wasm;
pub use wasm::{Wasm, WasmIncompatible};
#[cfg(test)]
mod tests;
