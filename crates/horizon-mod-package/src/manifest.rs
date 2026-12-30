//! `horizon-mod.toml`, a mod's manifest, and the `.hmod` file around it.
//!
//! Raw injection schema adapted from horizon-mixins (Copyright (c) 2026 levzzz),
//! MIT licensed; see `HORIZON_MIXINS_LICENSE` and `THIRD_PARTY_NOTICES.md`.
mod deps;
mod jar;
pub mod loops;
pub mod mixin;
mod wasm;
pub use jar::{
    JarConflict, JarInputsError, JarRef, JarRequirement, MissingJar, collect_jar_requirements,
    jar_requirements_for, missing_jars,
};
pub use wasm::{
    COMPATIBLE_CORES as WASM_COMPATIBLE_CORES, DENIED_CALLS as WASM_DENIED_CALLS, MAX_WASM, Wasm,
    WasmError, WasmImports, inspect_imports as inspect_wasm_imports, sha512_of,
};

use mod_surface::uses::USES_FILE;
pub use mod_surface::uses::UsedCalls;
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    io::Read,
    path::{Path, PathBuf},
};

/// The manifest's file name in a `.hmod` or a mod folder.
pub const MANIFEST: &str = "horizon-mod.toml";
/// Executable components are not content and are refused in a `.hmod`.
pub const WASM: &str = "mod.wasm";
/// The largest uses table ([`USES_FILE`]) a package may carry: what the surface crate reads.
pub const MAX_USES: u64 = mod_surface::uses::MAX_USES_BYTES as u64;
/// The content manifest API this build loads.
pub const API: &str = "0.2";
/// Namespaces no mod may claim: vanilla's, the convention tags' (mods add
/// to those, docs/modding/src/how-to/content-mods.md) and the game's own.
const RESERVED_NAMESPACES: [&str; 3] = ["minecraft", "c", "horizon"];
/// A mod's saved settings, shared by native mods and modpack overrides.
pub const STORAGE_DIR: &str = ".horizon-mod-data";
/// wasm32's whole address space in MiB (4 GiB): the most a mod may declare in `wasm_memory_mib`,
/// and an instance's group memory cap unless the player lowers it (`horizon-mods.txt`).
pub const MAX_WASM_MEMORY_MIB: u32 = 4096;

/// The largest manifest this build reads.
/// Maximum manifest bytes accepted by package readers and developer tools.
pub const MAX_MANIFEST: u64 = 32 << 20;

/// The most source files (`Cargo.toml`, `Cargo.lock`, `build.rs`, `src/**`, the root notices) a
/// package selects. Kept independent from content-file limits.
pub const MAX_SOURCE_FILES: usize = 65_536;
/// The most bytes those source files take, unpacked.
pub const MAX_SOURCE_BYTES: u64 = 64 << 20;

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// `[a-z0-9_]`, 1 to 64 characters: the mod's folder, log and settings key.
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub authors: Vec<String>,
    /// The Mods screen's `License:` line (a name such as `MIT`); empty shows it as not given.
    #[serde(default)]
    pub license: String,
    /// Where the license text is: the screen makes its name a link.
    #[serde(default)]
    pub license_url: Option<String>,
    /// The Mods screen's `Credits:` line.
    #[serde(default)]
    pub credits: String,
    /// The mod's home page, the Mods screen's Homepage button.
    #[serde(default)]
    pub homepage: Option<String>,
    /// Where to report problems, the Mods screen's Issues button.
    #[serde(default)]
    pub issues: Option<String>,
    /// The content API line: `0.2`.
    pub api: String,
    #[serde(default)]
    pub side: Side,
    pub capabilities: Vec<Capability>,
    /// Namespaces besides `id` that the mod's `assets/` and `data/` use, for
    /// a content mod whose files sit under other names than its id (Towns
    /// and Towers ships `kaisyn` and `towns_and_towers`). No two content mods
    /// that are on may share one (`content::clash`).
    #[serde(default)]
    pub namespaces: Vec<String>,
    /// Other native mods whose hooks must be available before this one.
    #[serde(default)]
    pub dependencies: std::collections::BTreeMap<String, Dependency>,
    /// Mods this one breaks with: the game refuses to start while one of them is loaded at a
    /// version the rule matches (NeoForge's `DependencyType.INCOMPATIBLE`).
    #[serde(default)]
    pub incompatible: std::collections::BTreeMap<String, Rule>,
    /// Mods this one works badly with: they load, with a warning (`DependencyType.DISCOURAGED`).
    #[serde(default)]
    pub discouraged: std::collections::BTreeMap<String, Rule>,
    /// Mods whose hooks run after this one's when they are loaded, without depending on them
    /// (`Ordering.BEFORE`).
    #[serde(default)]
    pub load_before: Vec<String>,
    /// Original Java jars, layered in list order below this mod's own files.
    #[serde(default)]
    pub jar: Vec<JarRef>,
    /// Exact build pins and support modules for a code mod.
    pub native: Option<Native>,
    /// A wasm mod's `mod.wasm`, its toolchain and what it was linked against.
    pub wasm: Option<Wasm>,
    /// The linear memory, in MiB (1 to [`MAX_WASM_MEMORY_MIB`]), this wasm mod or library expects
    /// its dependency group to have. The group gets the largest any member declares, up to the
    /// instance's cap; with none declared it gets 1 GiB. Native mods are not wasm groups: they
    /// share the game's memory, and the key means nothing to them.
    #[serde(default)]
    pub wasm_memory_mib: Option<u32>,
    /// Game internals used by this mod, fingerprinted against its pinned build.
    #[serde(default)]
    pub internals: Vec<Internal>,
    /// Free-form values other mods read through `PackageInfo::property`.
    #[serde(default)]
    pub properties: std::collections::BTreeMap<String, Property>,
    /// The Java mod a port was made from, so its licence travels with the port
    /// (docs/modpacks.md, Licences). Recorded only: nothing checks it yet.
    #[serde(default)]
    pub ported_from: Option<PortedFrom>,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default = "default_true")]
    pub default_enabled: bool,
    #[serde(default)]
    pub legacy_enabled_from: Vec<LegacyEnabledFrom>,
}

mod legacy;
pub use legacy::LegacyEnabledFrom;
use legacy::{default_true, validate_builtin_fields};

/// `ported_from = { id, version, license, url }`: the original mod as its own metadata names it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PortedFrom {
    /// The original's mod id (`fabric.mod.json` `id`, `mods.toml` `modId`).
    pub id: String,
    pub version: String,
    /// An SPDX id or the original's own licence string.
    pub license: String,
    /// The original's page, such as its Modrinth or CurseForge project.
    pub url: String,
}

/// Why a manifest that declares `[[inject]]` is refused.
pub const INJECT_REMOVED: &str = "[[inject]] was removed (#19576): listen through a typed hook in mod_api, \
     or change the function with [[native.mixin]]; remove the [[inject]] tables";

/// One `[properties]` value: a table or array is refused.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Property {
    Boolean(bool),
    Integer(i64),
    Float(f64),
    String(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dependency {
    Version(semver::VersionReq),
    Detailed(DependencyDetails),
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DependencyDetails {
    pub version: semver::VersionReq,
    #[serde(default)]
    pub optional: bool,
    /// Additional Cargo features requested from a native library dependency.
    #[serde(default)]
    pub features: Vec<String>,
    /// Cargo enables the library's default features unless explicitly disabled.
    #[serde(default, rename = "default-features")]
    pub default_features: Option<bool>,
    /// The installation on which this dependency declaration applies.
    #[serde(default = "both_sides")]
    pub side: Side,
    /// A mod-provided explanation.
    #[serde(default)]
    pub reason: Option<String>,
    /// An HTTPS link with more information.
    #[serde(default)]
    pub url: Option<String>,
    /// Dispatch ordering only; `none` does not remove a code link requirement.
    #[serde(default)]
    pub order: mod_vocab::DependencyOrder,
}

/// An `[incompatible]` or `[discouraged]` entry: the versions of the other mod it matches
/// (`"<2"`), or a table that also gives the player a reason and a link.
#[derive(Clone, Debug, PartialEq)]
pub enum Rule {
    Version(semver::VersionReq),
    Detailed(RuleDetails),
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RuleDetails {
    /// Every version when left out.
    #[serde(default)]
    pub version: semver::VersionReq,
    /// Why, shown when the rule fails.
    #[serde(default)]
    pub reason: Option<String>,
    /// Where to read more, shown with the reason: an `https://` link.
    #[serde(default)]
    pub url: Option<String>,
    /// Where the rule holds: both sides, or only the client or the dedicated server.
    #[serde(default = "both_sides")]
    pub side: Side,
}

fn both_sides() -> Side {
    Side::Both
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Native {
    pub game: String,
    pub horizon: String,
    pub mixins: String,
    /// Source-level edits of game functions, native only: the one form that compiles game code.
    #[serde(default)]
    pub mixin: Vec<mixin::Mixin>,
    #[serde(default)]
    pub module: Vec<Module>,
    /// Accessor and invoker bridges, forwarded as horizon-mixins' `[[bridge]]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bridge: Vec<mixin::Forwarded>,
    /// State fields added to game types, forwarded as horizon-mixins' `[[state]]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub state: Vec<mixin::Forwarded>,
    /// Slots of published game loops, native only (`mod_api::loops`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub r#loop: Vec<loops::Loop>,
    /// Lets the mod ask the player to open an existing save from the title screen (`request_world`); the
    /// question names the mod. Off unless declared. Only this mod's own declaration grants it: a request whose
    /// caller is unidentified is refused with `NotPermitted`, whatever other mods declare.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub world_control: bool,
    /// Whether the mod may regenerate the vanilla levels with `RuntimeLevels::reset_vanilla`; default off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub level_reset: bool,
    /// Whether the mod may save and close a vanilla or startup level with `RuntimeLevels::unload_world`; default off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub level_unload: bool,
    /// Whether the mod may start HTTP GETs with `http_get`; default off. On a server it is only half of the
    /// permission: the server admin's `[mod_http.<mod id>] hosts` in `server.toml` must also name each host, and
    /// by default none does. On a client it reaches public hosts only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub http: bool,
    /// Whether the mod may have the player's account join a server ID derived from the mod's own ID with
    /// `session_join` on a client; default off. The game asks the player, naming the mod, before the first join.
    /// The mod never gets the access token.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub session_join: bool,
    /// Whether the mod may open WebSockets with `websocket_open` on a client; default off. Only public hosts are
    /// reached.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub websocket: bool,
    /// Lets the mod use microphone capture (`microphone_permission`, `open_microphone_capture`);
    /// default off. Declaring it grants nothing by itself: the runtime permission state still
    /// decides, and capture refuses until a platform backend lands.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub microphone: bool,
    /// Whether the mod may open UDP datagram sockets with `open_udp_socket`; default off. Only this mod's own
    /// declaration grants it, so users and reviewers can see which mods talk beyond the game server.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub udp_socket: bool,
    /// Whether the mod may read and change the player's saved servers (`saved_servers`, `add_saved_server`,
    /// `remove_saved_server`); default off. Only this mod's own declaration grants it, so users and reviewers can
    /// see which mods read the addresses.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub saved_servers: bool,
}

/// One declared game internal, as listed in the pinned game's `internals.json`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Internal {
    pub path: String,
    /// The catalog's member kind, required when several kinds share the path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Optional pinning: the catalog fingerprint `internals add` writes. Absent, the build takes
    /// it from the pinned game's catalog, which `[native] horizon` fixes exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
}

/// A support module merged into a game crate, forwarded as horizon-mixins'
/// `[[module]]`: self-contained Rust items, emitted into `file` as
/// `mod name`, for helpers that need more than one function.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Module {
    pub id: String,
    /// The game source file that receives the module, as the pin indexes it.
    pub file: String,
    /// The module's Rust name under the destination file's top level.
    pub name: String,
    /// The payload's file in this package, under `src/`.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
}

pub use mod_vocab::Side;

/// What a content mod adds; the player sees it before turning the mod on.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum Capability {
    /// New blocks, items and mob effects from the mod's `data/` (API 0.2).
    Registries,
}
impl Capability {
    /// What the player reads before turning the mod on: "May <this>".
    pub fn describe(self) -> &'static str {
        match self {
            Capability::Registries => {
                "add blocks, items, mob effects and entity types to your worlds"
            }
        }
    }
}
impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Capability::Registries => f.write_str("registries"),
        }
    }
}

/// Whether a source pin is an exact lowercase Git object id.
pub fn revision(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn valid_mod_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && !reserved_mod_id(id)
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn reserved_mod_id(id: &str) -> bool {
    matches!(id, "con" | "prn" | "aux" | "nul")
        || (id.len() == 4
            && (id.starts_with("com") || id.starts_with("lpt"))
            && matches!(id.as_bytes()[3], b'1'..=b'9'))
}

fn rust_ident(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !name.as_bytes()[0].is_ascii_digit()
}

impl Internal {
    fn check_all(internals: &[Self]) -> Result<(), String> {
        let mut paths = std::collections::HashSet::new();
        for internal in internals {
            if internal.path.is_empty()
                || internal.hash.as_ref().is_some_and(String::is_empty)
                || internal.kind.as_ref().is_some_and(|kind| kind.is_empty())
                || !paths.insert((&internal.path, &internal.kind))
            {
                return Err(format!(
                    "{MANIFEST}: empty internal path, kind or hash, or duplicate internal path and kind"
                ));
            }
        }
        Ok(())
    }
}

/// Check the byte limit before decoding, so a valid prefix never stands in for the whole file.
pub(crate) fn read_bounded_text(
    reader: impl Read,
    name: &str,
    limit: u64,
) -> Result<String, String> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{name}: {e}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{name}: over {} MiB", limit >> 20));
    }
    String::from_utf8(bytes).map_err(|e| format!("{name}: {e}"))
}

pub(crate) fn read_manifest_text(reader: impl Read) -> Result<String, String> {
    read_bounded_text(reader, MANIFEST, MAX_MANIFEST)
}

impl Manifest {
    /// Reads and parses `horizon-mod.toml` from `path` under the [`MAX_MANIFEST`] boundary.
    pub fn read_file(path: &Path) -> Result<Self, String> {
        Self::read_file_with(path, Rules::Current)
    }

    /// Reads a bounded manifest from `path` using the rules appropriate to its build.
    pub fn read_file_with(path: &Path, rules: Rules) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|e| format!("{MANIFEST}: {e}"))?;
        let text = read_manifest_text(file)?;
        Self::parse_with(&text, rules)
    }

    /// Why this mod is tied to one exact build (a non-fingerprintable `[native.*]` table such as
    /// `bridge`, `module`, or `state`); `None` for an API-only mod or one whose declared game code
    /// (`[[native.mixin]]`, `[[native.loop]]`, `[[internals]]`) is judged by its fingerprints.
    pub fn exact_build_reason(&self) -> Option<String> {
        let native = self.native.as_ref()?;
        let table = if !native.bridge.is_empty() {
            "bridge"
        } else if !native.module.is_empty() {
            "module"
        } else if !native.state.is_empty() {
            "state"
        } else {
            return None;
        };
        Some(format!("it has a [native.{table}] table"))
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        Self::parse_with(text, Rules::Current)
    }

    /// [`Self::parse`] under `under`.
    pub fn parse_with(text: &str, under: Rules) -> Result<Self, String> {
        let both = || {
            format!(
                "{MANIFEST}: a mod is [native] or [wasm], not both; only [native] tables \
                 compile game code, so a wasm mod has no mixin, bridge, state or module"
            )
        };
        // A wasm manifest whose only fault is its `[native]` table is told that, not which
        // pin a half-written `[native]` lacks. Any other error stays the one reported.
        // A wasm mod's loop row is refused by its own name, whatever else the manifest holds.
        let wasm_loop = || {
            let table = toml::from_str::<toml::Table>(text).ok()?;
            table.get("wasm")?;
            let row = table.get("native")?.get("loop")?.as_array()?.first()?;
            Some(format!(
                "{MANIFEST}: {}",
                loops::LoopError::Wasm {
                    id: format!(
                        "{}:{}",
                        table.get("id").and_then(toml::Value::as_str).unwrap_or("?"),
                        row.get("id").and_then(toml::Value::as_str).unwrap_or("?")
                    ),
                    target: row
                        .get("loop")
                        .and_then(toml::Value::as_str)
                        .unwrap_or("?")
                        .to_owned()
                }
            ))
        };
        let m: Manifest = toml::from_str(text).map_err(|e| {
            // Serde knows the rejected field; this owning boundary supplies its provenance.
            // `inject` is an unknown field now; a manifest that has it is told why.
            if toml::from_str::<toml::Table>(text).is_ok_and(|table| table.contains_key("inject")) {
                return format!("{MANIFEST}: {INJECT_REMOVED}");
            }
            let native_alone = toml::from_str::<toml::Table>(text).is_ok_and(|mut table| {
                table.contains_key("wasm")
                    && table.remove("native").is_some()
                    && table.try_into::<Manifest>().is_ok()
            });
            if native_alone {
                wasm_loop().unwrap_or_else(both)
            } else {
                format!("{MANIFEST}: {e}")
            }
        })?;
        Internal::check_all(&m.internals)?;
        if !m.internals.is_empty() && m.native.is_none() && m.wasm.is_none() {
            return Err(format!(
                "{MANIFEST}: internals need a [native] or [wasm] mod"
            ));
        }
        if reserved_mod_id(&m.id) {
            return Err(format!(
                "{MANIFEST}: id {:?} is a reserved Windows device name",
                m.id
            ));
        }
        if !valid_mod_id(&m.id) {
            return Err(format!(
                "{MANIFEST}: id {:?} is not [a-z0-9_]{{1,64}}",
                m.id
            ));
        }
        // The id is the mod's first owned namespace, so the reserved ones are refused here too.
        if RESERVED_NAMESPACES.contains(&m.id.as_str()) {
            return Err(format!(
                "{MANIFEST}: id {} is a namespace no mod may claim",
                m.id
            ));
        }
        if let Err(error) = crate::dependencies::parse_version(&m.version) {
            return Err(format!(
                "{MANIFEST}: {}: invalid version {:?}: {error}",
                m.id, m.version
            ));
        }
        let rules = m.incompatible.iter().chain(&m.discouraged);
        for id in m
            .dependencies
            .keys()
            .chain(rules.clone().map(|(id, _)| id))
            .chain(&m.load_before)
        {
            if !valid_mod_id(id) {
                return Err(format!("{MANIFEST}: invalid dependency id {id:?}"));
            }
        }
        let rule_notes = rules.map(|(id, rule)| {
            let details = rule.details();
            (id, details.url)
        });
        let dependency_notes = m.dependencies.iter().map(|(id, dependency)| {
            let details = dependency.details();
            (id, details.url)
        });
        if m.native.is_none()
            && let Some((id, _)) = m.dependencies.iter().find(|(_, dependency)| {
                matches!(dependency, Dependency::Detailed(details)
                        if !details.features.is_empty() || details.default_features.is_some())
            })
        {
            return Err(format!(
                "{MANIFEST}: Cargo features for {id} need a [native] mod"
            ));
        }
        for (id, url) in rule_notes.chain(dependency_notes) {
            if url.as_ref().is_some_and(|url| !url.starts_with("https://")) {
                return Err(format!("{MANIFEST}: rule for {id}: url is not https://"));
            }
        }
        if let Some(mib) = m.wasm_memory_mib
            && !(1..=MAX_WASM_MEMORY_MIB).contains(&mib)
        {
            return Err(format!(
                "{MANIFEST}: wasm_memory_mib {mib} is not 1 to {MAX_WASM_MEMORY_MIB} (wasm32's 4 GiB)"
            ));
        }
        validate_builtin_fields(&m)?;
        if m.native.is_some() && m.wasm.is_some() {
            if let Some(refusal) = wasm_loop() {
                return Err(refusal);
            }
            return Err(format!(
                "{MANIFEST}: a mod is [native] or [wasm], not both; only [native] tables compile game code, so a wasm mod has no mixin, bridge, state or module"
            ));
        }
        mixin::Mixin::check_all(
            m.native
                .as_ref()
                .map(|n| n.mixin.as_slice())
                .unwrap_or_default(),
            &m.id,
            under,
        )
        .map_err(|e| format!("{MANIFEST}: {e}"))?;
        loops::Loop::check_all(
            m.native
                .as_ref()
                .map(|n| n.r#loop.as_slice())
                .unwrap_or_default(),
            &m.id,
        )
        .map_err(|e| format!("{MANIFEST}: {e}"))?;
        if let Some(entry) = m
            .native
            .as_ref()
            .map(|n| n.mixin.as_slice())
            .unwrap_or_default()
            .iter()
            .find(|entry| {
                m.dependencies.keys().any(|id| {
                    entry.target.split("::").next() == Some(id.replace('-', "_").as_str())
                })
            })
        {
            return Err(format!(
                "{MANIFEST}: {}",
                mixin::MixinError::Invalid {
                    id: format!("{}:{}", m.id, entry.id),
                    field: "target",
                    fix: "a mixin targets a game function",
                }
            ));
        }
        if let Some(native) = &m.native {
            // Native source edits share one id space.
            let mut ids = std::collections::HashSet::new();
            for id in native
                .mixin
                .iter()
                .map(|entry| &entry.id)
                .chain(native.bridge.iter().chain(&native.state).map(|row| &row.id))
                .chain(native.r#loop.iter().map(|row| &row.id))
            {
                if id.trim().is_empty() || !ids.insert(id) {
                    return Err(format!(
                        "{MANIFEST}: empty or duplicate mixin, bridge, state or loop id"
                    ));
                }
            }
            // A bridge's id becomes part of its accessor's name: `-` reads as `_`, and case is
            // dropped, so the id is that alphabet and no two ids may give one name.
            let mut accessors = std::collections::HashMap::new();
            for bridge in &native.bridge {
                let id = &bridge.id;
                if !id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                {
                    return Err(format!(
                        "{MANIFEST}: E_MIXIN_INVALID: {}:{id}: invalid id; a bridge id is ASCII letters, digits, `_` and `-`",
                        m.id
                    ));
                }
                if let Some(other) = accessors.insert(id.replace('-', "_").to_ascii_lowercase(), id)
                {
                    return Err(format!(
                        "{MANIFEST}: E_MIXIN_INVALID: {}:{id}: invalid id; it gives the same accessor name as bridge `{other}`",
                        m.id
                    ));
                }
            }
            for module in &native.module {
                if module.id.trim().is_empty() || !ids.insert(&module.id) {
                    return Err(format!("{MANIFEST}: empty or duplicate module id"));
                }
                if !plain_path(&module.file) {
                    return Err(format!("{MANIFEST}: module file must be a plain path"));
                }
                if !rust_ident(&module.name) {
                    return Err(format!("{MANIFEST}: module name must be an identifier"));
                }
                if !plain_path(&module.source) || !source_file(&module.source) {
                    return Err(format!(
                        "{MANIFEST}: module source must be a file under src/"
                    ));
                }
                if let Some(visibility) = &module.visibility
                    && !matches!(visibility.as_str(), "pub" | "pub(crate)")
                {
                    return Err(format!(
                        "{MANIFEST}: module visibility must be pub or pub(crate)"
                    ));
                }
            }
            if native.game.is_empty() || !revision(&native.horizon) || !revision(&native.mixins) {
                return Err(format!(
                    "{MANIFEST}: native requires game and exact revisions"
                ));
            }
        }
        if m.api != API {
            return Err(format!(
                "unsupported content API {}; this Horizon reads {API}",
                m.api
            ));
        }
        if m.capabilities != [Capability::Registries] {
            return Err(format!(
                "{MANIFEST}: a content mod has capabilities = [\"registries\"]"
            ));
        }
        for (field, url) in [
            ("license_url", &m.license_url),
            ("homepage", &m.homepage),
            ("issues", &m.issues),
        ] {
            if let Some(url) = url
                && (url.len() > 2048
                    || !(url.starts_with("https://") || url.starts_with("http://")))
            {
                return Err(format!(
                    "{MANIFEST}: {field} is an http(s) link of at most 2048 characters"
                ));
            }
        }
        if let Some(from) = &m.ported_from {
            if [&from.id, &from.version, &from.license]
                .iter()
                .any(|text| text.trim().is_empty() || text.len() > 256)
            {
                return Err(format!(
                    "{MANIFEST}: ported_from needs id, version and license, each at most 256 bytes"
                ));
            }
            if from.url.len() > 2048
                || !(from.url.starts_with("https://") || from.url.starts_with("http://"))
            {
                return Err(format!(
                    "{MANIFEST}: ported_from url is an http(s) link of at most 2048 characters"
                ));
            }
        }
        for (i, ns) in m.namespaces.iter().enumerate() {
            // Vanilla's namespace characters, at most as long as an id.
            let chars_ok = (1..=64).contains(&ns.len())
                && ns
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b));
            if !chars_ok {
                return Err(format!(
                    "{MANIFEST}: namespace {ns:?} is not [a-z0-9_.-]{{1,64}}"
                ));
            }
            // Windows drops a folder name's trailing dot, so `horizon.` would write into
            // `horizon`; a leading one is refused alike.
            if ns.starts_with('.') || ns.ends_with('.') {
                return Err(format!(
                    "{MANIFEST}: namespace {ns:?} starts or ends with a dot"
                ));
            }
            if RESERVED_NAMESPACES.contains(&ns.as_str()) {
                return Err(format!(
                    "{MANIFEST}: namespace {ns} is not a mod's to claim (only to add to its tags)"
                ));
            }
            if *ns == m.id || m.namespaces[..i].contains(ns) {
                return Err(format!("{MANIFEST}: namespace {ns} is listed twice"));
            }
        }
        Ok(m)
    }
    /// The namespaces the mod's content owns: its id, then `namespaces`.
    pub fn owned_namespaces(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.id.as_str()).chain(self.namespaces.iter().map(String::as_str))
    }
    /// The refusal of a `side = "server"` or `side = "both_optional"` mod whose code declares
    /// registry content (one of `declared`, each its registry kind and id, in a namespace it
    /// owns), naming the mod, the kind and the id: every client must have that content.
    pub fn server_only_declaration<'a>(
        &self,
        mut declared: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Option<String> {
        let label = match self.side {
            Side::Server => "server",
            Side::BothOptional => "both_optional",
            _ => return None,
        };
        let (kind, id) = declared.find(|(_, id)| {
            let ns = id.split_once(':').map_or("", |(ns, _)| ns);
            self.owned_namespaces().any(|owned| owned == ns)
        })?;
        Some(format!(
            "{}: a side = \"{label}\" mod declares the {kind} {id}, which every client must have; \
             declare side = \"both\"",
            self.id
        ))
    }
}

/// Top-level paths of the native mod format from before the `.hmod` SDK. A package holding one is
/// refused: it has to be made again for the new SDK.
pub const LEGACY_PATHS: [&str; 4] = [
    "horizon-native.json",
    "horizon-mixin.toml",
    "native",
    "rust",
];

/// Whether archive path `name` belongs to the native format from before the `.hmod` SDK.
pub fn legacy_path(name: &str) -> bool {
    LEGACY_PATHS.contains(&name.split('/').next().unwrap_or(""))
}

/// Folders of a mod's project that are never part of its package: Git's, Cargo's build output
/// and the pinned SDK the mod tool fetches into `.horizon/`.
pub const NOT_PACKAGED: [&str; 3] = [".git", "target", ".horizon"];

/// A source file that belongs to the flat Cargo project, not its resource packs.
pub fn source_file(name: &str) -> bool {
    if name.split('/').any(|part| NOT_PACKAGED.contains(&part)) {
        return false;
    }
    name == "Cargo.toml"
        || name == "Cargo.lock"
        || name == "build.rs"
        || (name.starts_with("src/") && (name.ends_with(".rs") || name.ends_with(".toml")))
        || (!name.contains('/')
            && ["README", "LICENSE", "LICENCE", "COPYING", "NOTICE"]
                .iter()
                .any(|prefix| name.starts_with(prefix)))
}

pub(crate) fn plain_path(name: &str) -> bool {
    path_problem(name).is_none()
}

/// Why `name` is no plain relative path every platform writes as the file it names. ASCII only,
/// so the case-folded names the package checks compare are the file system's: no normalisation
/// tells a composed `é` from `e` and a combining accent, which macOS stores as one.
pub(crate) fn path_problem(name: &str) -> Option<&'static str> {
    if !name.is_ascii() {
        return Some("entry names must be ASCII");
    }
    if name.starts_with('/') || name.contains(['\\', ':']) {
        return Some("entry names are relative and separated by `/`");
    }
    name.split('/').find_map(|part| {
        if part.is_empty() || part == "." || part == ".." {
            Some("entry names have no empty, `.` or `..` parts")
        } else {
            part_problem(part)
        }
    })
}

/// Why a path part names another file, or none, on some platform: a trailing dot or space
/// (Windows drops them, so `a.` and `a ` are `a`), a `~` (NTFS short names such as `resour~1.rs`
/// alias long ones), a Windows device name whatever its case, extension or trailing spaces
/// (`COM¹`-`COM³` and `LPT¹`-`LPT³` too), or more than the 255 bytes file systems take.
pub(crate) fn part_problem(part: &str) -> Option<&'static str> {
    let stem = part.split('.').next().unwrap_or(part).trim_end_matches(' ');
    let stem = stem.to_ascii_lowercase();
    let superscript = ["com", "lpt"].iter().any(|device| {
        stem.strip_prefix(device)
            .is_some_and(|n| ["¹", "²", "³"].contains(&n))
    });
    if part.ends_with(['.', ' ']) {
        Some("no part of an entry name may end in a dot or space, which Windows drops")
    } else if part.contains('~') {
        Some("entry names may not hold `~`, which Windows short names use")
    } else if reserved_mod_id(&stem) || superscript {
        Some("no part of an entry name may be a Windows device name")
    } else if part.len() > 255 {
        Some("no part of an entry name may be longer than 255 bytes")
    } else {
        None
    }
}

/// Which of this program's rules a manifest is read under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rules {
    /// A mod written, installed or staged for a new build: every rule.
    Current,
    /// A mod already compiled into a native build, read to identify it or to prepare that
    /// build's launch. A build-input rule added after the build was made (an OVERWRITE mixin's
    /// fingerprint pin, #20554) is not applied: the build passed its own launcher's rules, and
    /// its program reads these packages again with its own as it starts
    /// ([`crate::runtime::Runtime::load`]).
    Built,
}

/// A mod as found on disk.
pub struct Package {
    pub manifest: Manifest,
    pub icon: Option<crate::icon::Icon>,
    pub layouts: crate::layouts::Layouts,
}
impl Package {
    /// The kind of this validated package, independent of its install folder.
    pub fn is_native(&self) -> bool {
        self.manifest.native.is_some()
    }

    /// Whether the package carries Rust source: a native mod, or a wasm mod built from it.
    fn has_source(&self) -> bool {
        self.manifest.native.is_some()
            || self
                .manifest
                .wasm
                .as_ref()
                .is_some_and(|w| w.built_with().is_none())
    }

    /// The package's `mod.wasm`, checked against its `[wasm]` section.
    pub fn read_wasm(path: &Path) -> Result<Vec<u8>, String> {
        Self::read(path)?.wasm(path)
    }

    /// The `mod.wasm` of this package, read from `path`, checked against its `[wasm]` section.
    pub fn wasm(&self, path: &Path) -> Result<Vec<u8>, String> {
        let wasm = self
            .manifest
            .wasm
            .as_ref()
            .ok_or(WasmError::Undeclared.to_string())?;
        // Read at most one byte past the cap, so an oversized file is refused unread.
        let mut bytes = Vec::new();
        let read = if path.is_dir() {
            std::fs::File::open(path.join(WASM))
                .map_err(|e| format!("{WASM}: {e}"))?
                .take(MAX_WASM + 1)
                .read_to_end(&mut bytes)
        } else {
            #[cfg(target_arch = "wasm32")]
            return Err("archive I/O is unavailable on wasm32".into());
            #[cfg(not(target_arch = "wasm32"))]
            {
                let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
                let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
                zip.by_name(WASM)
                    .map_err(|_| WasmError::Missing.to_string())?
                    .take(MAX_WASM + 1)
                    .read_to_end(&mut bytes)
            }
        };
        read.map_err(|e| format!("{WASM}: {e}"))?;
        wasm.check(&bytes).map_err(|e| e.to_string())?;
        Ok(bytes)
    }

    /// The API's calls this package's `uses.json` lists, or `None` when it carries
    /// no list this build reads.
    pub fn used_calls(path: &Path) -> Option<UsedCalls> {
        let mut bytes = Vec::new();
        if path.is_dir() {
            std::fs::File::open(path.join(USES_FILE))
                .ok()?
                .take(MAX_USES + 1)
                .read_to_end(&mut bytes)
                .ok()?;
        } else {
            #[cfg(target_arch = "wasm32")]
            return None;
            #[cfg(not(target_arch = "wasm32"))]
            {
                let mut zip = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
                zip.by_name(USES_FILE)
                    .ok()?
                    .take(MAX_USES + 1)
                    .read_to_end(&mut bytes)
                    .ok()?;
            }
        }
        Some(mod_surface::uses::UsesTable::read(&bytes).ok()?.calls())
    }

    /// Read a flat `.hmod` or project folder, without executing native code.
    pub fn read(path: &Path) -> Result<Self, String> {
        Self::read_with(path, Rules::Current)
    }

    /// [`Self::read`] under `rules`.
    pub fn read_with(path: &Path, rules: Rules) -> Result<Self, String> {
        Self::read_path(path, rules, false)
    }

    /// The project folder of a wasm mod that isn't built yet, and its files: a crate with neither
    /// `[native]` nor the `[wasm]` table and `mod.wasm` its build writes. Everything else is
    /// checked as [`Self::read`] and [`Self::directory_files`] do.
    pub fn read_unbuilt(
        root: &Path,
    ) -> Result<(Self, std::collections::BTreeMap<String, Vec<u8>>), String> {
        let package = Self::read_path(root, Rules::Current, true)?;
        let files = package.files_in(root, true)?;
        Ok((package, files))
    }

    fn read_path(path: &Path, rules: Rules, unbuilt: bool) -> Result<Self, String> {
        let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
        let mut icon = None;
        let mut has_cargo = false;
        let mut has_source = false;
        let has_wasm;
        let toml = if metadata.is_dir() {
            for old in LEGACY_PATHS {
                if std::fs::symlink_metadata(path.join(old)).is_ok() {
                    return Err(format!("{old}: unsupported package path"));
                }
            }
            if std::fs::symlink_metadata(path.join("Cargo.toml")).is_ok() {
                check_folder_file(path, "Cargo.toml")?;
                has_cargo = true;
            }
            if let Ok(source) = std::fs::symlink_metadata(path.join("src")) {
                if !source.is_dir() {
                    return Err("src: unsupported package path".into());
                }
                has_source = true;
            }
            let icon_path = path.join("icon.png");
            match std::fs::symlink_metadata(&icon_path) {
                Ok(metadata) => {
                    check_folder_file(path, "icon.png")?;
                    if metadata.len() > crate::icon::MAX_ICON as u64 {
                        return Err("icon.png exceeds 256 KiB".into());
                    }
                    let mut bytes = Vec::new();
                    std::fs::File::open(&icon_path)
                        .map_err(|e| format!("icon.png: {e}"))?
                        .take(crate::icon::MAX_ICON as u64 + 1)
                        .read_to_end(&mut bytes)
                        .map_err(|e| format!("icon.png: {e}"))?;
                    icon = Some(crate::icon::Icon::parse(bytes)?);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("icon.png: {e}")),
            }
            check_folder_file(path, MANIFEST)?;
            has_wasm = std::fs::symlink_metadata(path.join(WASM)).is_ok();
            check_folder_contents(path, &crate::content::folder_files(path)?)?;
            read_manifest_text(
                std::fs::File::open(path.join(MANIFEST)).map_err(|e| format!("{MANIFEST}: {e}"))?,
            )?
        } else {
            if !metadata.is_file() {
                return Err(format!(
                    "{}: unsupported file type in a content mod",
                    path.display()
                ));
            }
            #[cfg(target_arch = "wasm32")]
            return Err("archive I/O is unavailable on wasm32".into());
            #[cfg(not(target_arch = "wasm32"))]
            {
                let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
                let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
                return Self::read_zip_with(&mut zip, rules);
            }
        };
        let mut package =
            Self::from_parts(&toml, rules, icon, has_cargo, has_source, has_wasm, unbuilt)?;
        match std::fs::File::open(path.join(crate::layouts::FILE)) {
            Ok(file) => {
                check_folder_file(path, crate::layouts::FILE)?;
                package.layouts = crate::layouts::Layouts::read(file)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("layouts.json: {e}")),
        }
        if package.manifest.wasm.is_some() {
            package.wasm(path)?;
        }
        Ok(package)
    }

    /// Read and validate an archive from bytes the caller has already opened: the same rule
    /// [`read_zip`](Self::read_zip) applies, so what a caller mounts is what these checks read
    /// rather than a pathname that may hold another package by the time it is opened again.
    pub fn read_stream<R: Read + std::io::Seek>(reader: R) -> Result<Self, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = reader;
            Err("archive I/O is unavailable on wasm32".into())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut zip = zip::ZipArchive::new(reader).map_err(|e| e.to_string())?;
            Self::read_zip(&mut zip)
        }
    }

    /// Read and validate an archive, including all selected source and resource entries.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_zip<R: Read + std::io::Seek>(zip: &mut zip::ZipArchive<R>) -> Result<Self, String> {
        Self::read_zip_with(zip, Rules::Current)
    }

    /// [`Self::read_zip`] under `rules`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_zip_with<R: Read + std::io::Seek>(
        zip: &mut zip::ZipArchive<R>,
        rules: Rules,
    ) -> Result<Self, String> {
        let mut icon = None;
        let mut has_cargo = false;
        let mut has_source = false;
        let mut has_wasm = false;
        let mut entries = Vec::new();
        let mut layouts = None;
        let mut uses = false;
        let mut folded = std::collections::HashSet::new();
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
            let name = entry.name().map_err(|e| e.to_string())?.into_owned();
            let mode = entry.unix_mode().unwrap_or_default();
            entries.push((name.clone(), entry.size(), entry.is_dir()));
            // Every entry, a content-only package's too: a reader that takes `\` for `/` (the
            // resource loader does) must see the same names the checks below saw.
            let path = name.strip_suffix('/').unwrap_or(&name);
            if let Some(why) = path_problem(path) {
                return Err(format!("invalid package path: {name:?}: {why}; rename it"));
            }
            // One file where case is ignored (Windows, macOS): staging writes one over the other.
            if !folded.insert(path.to_ascii_lowercase()) {
                return Err(format!("duplicate package path, ignoring case: {name}"));
            }
            let first = name.split('/').next().unwrap_or("");
            if legacy_path(&name) {
                return Err(format!("{name}: unsupported package path"));
            }
            has_source |= first == "src";
            if entry.is_dir() && matches!(mode & 0o170000, 0 | 0o040000) {
                continue;
            }
            has_cargo |= name == "Cargo.toml";
            // The one executable a package may carry, checked against `[wasm]` below.
            if name == WASM && matches!(mode & 0o170000, 0 | 0o100000) {
                has_wasm = true;
                continue;
            }
            if name == crate::layouts::FILE && matches!(mode & 0o170000, 0 | 0o100000) {
                if layouts.is_some() {
                    return Err("duplicate layouts.json".into());
                }
                layouts = Some(crate::layouts::Layouts::read(&mut entry)?);
                continue;
            }
            if name == USES_FILE && matches!(mode & 0o170000, 0 | 0o100000) {
                if uses {
                    return Err(format!("duplicate {USES_FILE}"));
                }
                if entry.size() > MAX_USES {
                    return Err(format!("{USES_FILE} exceeds {} MiB", MAX_USES >> 20));
                }
                uses = true;
                continue;
            }
            check_file(&name, mode, || Ok(&mut entry)).map_err(|e| e.to_string())?;
            if name == "icon.png" {
                if icon.is_some() {
                    return Err("duplicate icon.png".into());
                }
                if entry.size() > crate::icon::MAX_ICON as u64 {
                    return Err("icon.png exceeds 256 KiB".into());
                }
                let mut bytes = Vec::new();
                drop(entry);
                zip.by_index(i)
                    .map_err(|e| e.to_string())?
                    .take(crate::icon::MAX_ICON as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|e| format!("icon.png: {e}"))?;
                icon = Some(crate::icon::Icon::parse(bytes)?);
            }
        }
        let toml = read_manifest_text(
            zip.by_name(MANIFEST)
                .map_err(|e| format!("{MANIFEST}: {e}"))?,
        )?;
        let mut package =
            Self::from_parts(&toml, rules, icon, has_cargo, has_source, has_wasm, false)?;
        if uses && package.manifest.native.is_none() && package.manifest.wasm.is_none() {
            return Err(format!("a content mod has no code, so no {USES_FILE}"));
        }
        if let Some(wasm) = &package.manifest.wasm {
            let mut bytes = Vec::new();
            zip.by_name(WASM)
                .map_err(|e| format!("{WASM}: {e}"))?
                .take(MAX_WASM + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("{WASM}: {e}"))?;
            wasm.check(&bytes).map_err(|e| e.to_string())?;
        }
        package.layouts = layouts.unwrap_or_default();
        // Content files are counted and validated for every package, including
        // content-only archives; only the native source checks below stay
        // conditional on source/wasm being present.
        let mut resource_count = 0usize;
        let mut resource_bytes = 0u64;
        for (name, size, directory) in &entries {
            if !directory && (name.starts_with("assets/") || name.starts_with("data/")) {
                crate::content::check_path(name)?;
                crate::content::check_namespace(name, &package.manifest)?;
                if *size > crate::content::MAX_FILE {
                    return Err(format!("{name} exceeds the content file size limit"));
                }
                resource_count += 1;
                resource_bytes = resource_bytes
                    .checked_add(*size)
                    .ok_or("content too large")?;
            }
        }
        let max_content_files = crate::content::max_files();
        if resource_count > max_content_files || resource_bytes > crate::content::MAX_TOTAL {
            return Err("content exceeds its entry or size limit".into());
        }
        if package.has_source() || package.manifest.wasm.is_some() {
            let mut names = std::collections::HashSet::new();
            let mut source_count = 0usize;
            let mut source_bytes = 0u64;
            for (name, size, directory) in entries {
                let path = if directory {
                    name.trim_end_matches('/')
                } else {
                    &name
                };
                if !plain_path(path) || !names.insert(name.clone()) {
                    return Err(format!("invalid or duplicate package path: {name}"));
                }
                if !directory {
                    if name != MANIFEST
                        && name != crate::layouts::FILE
                        && name != USES_FILE
                        && name != "icon.png"
                        && !(name == WASM && package.manifest.wasm.is_some())
                        && !name.starts_with("assets/")
                        && !name.starts_with("data/")
                        && !source_file(&name)
                    {
                        return Err(format!("unexpected package path: {name}"));
                    }
                    if source_file(&name) {
                        source_count += 1;
                        source_bytes = source_bytes
                            .checked_add(size)
                            .ok_or("native package too large")?;
                    }
                }
            }
            if source_count > MAX_SOURCE_FILES || source_bytes > MAX_SOURCE_BYTES {
                return Err("native package exceeds its entry or size limit".into());
            }
        }
        Ok(package)
    }

    fn from_parts(
        text: &str,
        rules: Rules,
        icon: Option<crate::icon::Icon>,
        has_cargo: bool,
        has_source: bool,
        has_wasm: bool,
        unbuilt: bool,
    ) -> Result<Self, String> {
        let manifest = Manifest::parse_with(text, rules)?;
        let package = Package {
            manifest,
            icon,
            layouts: Default::default(),
        };
        if has_cargo != (unbuilt || package.has_source()) || has_source != has_cargo {
            return Err("inconsistent code declaration ([native] or [wasm]) and source".into());
        }
        match (has_wasm, package.manifest.wasm.is_some()) {
            (true, false) => return Err(WasmError::Undeclared.to_string()),
            (false, true) => return Err(WasmError::Missing.to_string()),
            _ => {}
        }
        Ok(package)
    }
    /// Whether the mod at `path` (a `.hmod` or a folder) has a [`MANIFEST`].
    pub fn has_manifest(path: &Path) -> bool {
        if path.is_dir() {
            return path.join(MANIFEST).is_file();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            std::fs::File::open(path)
                .ok()
                .and_then(|f| zip::ZipArchive::new(f).ok())
                .is_some_and(|mut zip| zip.by_name(MANIFEST).is_ok())
        }
        #[cfg(target_arch = "wasm32")]
        false
    }
    /// Select and validate a flat project's source and resource files deterministically.
    pub fn directory_files(
        &self,
        root: &Path,
    ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, String> {
        self.files_in(root, self.has_source())
    }

    fn files_in(
        &self,
        root: &Path,
        source: bool,
    ) -> Result<std::collections::BTreeMap<String, Vec<u8>>, String> {
        let content = crate::Content::read(root, &self.manifest)?;
        let mut files = std::collections::BTreeMap::new();
        let mut reader = content.reader()?;
        for name in &content.files {
            files.insert(name.clone(), reader.read(name)?);
        }
        if let Ok(file) = std::fs::File::open(root.join(crate::layouts::FILE)) {
            let mut bytes = Vec::new();
            file.take((1 << 20) + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            crate::layouts::Layouts::read(bytes.as_slice())?;
            files.insert(crate::layouts::FILE.into(), bytes);
        }
        if let Some(icon) = &self.icon {
            files.insert("icon.png".to_string(), icon.bytes().to_vec());
        }
        if self.manifest.wasm.is_some() {
            files.insert(WASM.to_owned(), self.wasm(root)?);
        }
        if source {
            fn walk(
                root: &Path,
                dir: &Path,
                files: &mut std::collections::BTreeMap<String, Vec<u8>>,
                source_bytes: &mut u64,
                source_count: &mut usize,
            ) -> Result<(), String> {
                for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
                    let entry = entry.map_err(|e| e.to_string())?;
                    let path = entry.path();
                    let relative = path.strip_prefix(root).map_err(|e| e.to_string())?;
                    let name = relative
                        .to_str()
                        .ok_or("non-UTF-8 package path")?
                        .replace('\\', "/");
                    let kind = entry.file_type().map_err(|e| e.to_string())?;
                    if kind.is_dir() {
                        if entry
                            .file_name()
                            .to_str()
                            .is_some_and(|name| NOT_PACKAGED.contains(&name))
                            || matches!(name.as_str(), "assets" | "data")
                        {
                            continue;
                        }
                        walk(root, &path, files, source_bytes, source_count)?;
                    } else if source_file(&name) {
                        check_folder_file(root, &name)?;
                        let size = entry.metadata().map_err(|e| e.to_string())?.len();
                        *source_bytes = source_bytes
                            .checked_add(size)
                            .ok_or("native package too large")?;
                        *source_count += 1;
                        if *source_bytes > MAX_SOURCE_BYTES || *source_count > MAX_SOURCE_FILES {
                            return Err("native package exceeds its entry or size limit".into());
                        }
                        files.insert(name, std::fs::read(path).map_err(|e| e.to_string())?);
                    } else if name.ends_with(".rs") || (name.ends_with(".toml") && name != MANIFEST)
                    {
                        return Err(format!("unexpected package path: {name}"));
                    }
                }
                Ok(())
            }
            let (mut source_bytes, mut source_count) = (0, 0);
            walk(root, root, &mut files, &mut source_bytes, &mut source_count)?
        }
        let file =
            std::fs::File::open(root.join(MANIFEST)).map_err(|e| format!("{MANIFEST}: {e}"))?;
        files.insert(MANIFEST.to_owned(), read_manifest_text(file)?.into_bytes());
        Ok(files)
    }

    /// Pack a flat project, selecting its source and resource files deterministically.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn pack_directory(root: &Path) -> Result<Vec<u8>, String> {
        Self::pack_directory_with(root, None)
    }

    /// The bytes of entry `name` in the `.hmod` at `path`, refused past `most` bytes; `None` when
    /// it has no such entry.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn entry(path: &Path, name: &str, most: u64) -> Result<Option<Vec<u8>>, String> {
        let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("{}: {e}", path.display()))?;
        let entry = match zip.by_name(name) {
            Ok(entry) => entry,
            Err(zip::result::ZipError::FileNotFound) => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let mut bytes = Vec::new();
        entry
            .take(most + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("{name}: {e}"))?;
        if bytes.len() as u64 > most {
            return Err(format!("{name}: over {most} bytes"));
        }
        Ok(Some(bytes))
    }

    /// [`Package::pack_directory`], carrying `uses` as the package's [`USES_FILE`] table when given.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn pack_directory_with(root: &Path, uses: Option<&[u8]>) -> Result<Vec<u8>, String> {
        let package = Self::read(root)?;
        let mut files = package.directory_files(root)?;
        if let Some(uses) = uses {
            files.insert(USES_FILE.to_owned(), uses.to_vec());
        }
        let text = String::from_utf8(files.remove(MANIFEST).expect("selected manifest"))
            .map_err(|e| e.to_string())?;
        let files: Vec<_> = files
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
            .collect();
        Self::write_files(&text, &files)
    }

    /// The `.hmod` bytes for `manifest_text` and selected project files.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn write_files(manifest_text: &str, files: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
        use std::io::Write;
        let manifest = Manifest::parse(manifest_text)?;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        let err = |e: zip::result::ZipError| e.to_string();
        let mut put = |name: &str, bytes: &[u8]| -> Result<(), String> {
            zip.start_file(name, options).map_err(err)?;
            zip.write_all(bytes).map_err(|e| e.to_string())
        };
        put(MANIFEST, manifest_text.as_bytes())?;
        for (name, bytes) in files {
            let code = manifest.native.is_some() || manifest.wasm.is_some();
            let source = code && source_file(name);
            if let Some(why) = path_problem(name).filter(|_| source) {
                return Err(format!("{name:?}: {why}; rename it"));
            }
            if *name == crate::layouts::FILE {
                crate::layouts::Layouts::read(*bytes)?;
                put(name, bytes)?;
                continue;
            }
            if *name == WASM && manifest.wasm.is_some() {
                put(name, bytes)?;
                continue;
            }
            if *name == USES_FILE && code {
                if bytes.len() as u64 > MAX_USES {
                    return Err(format!("{USES_FILE} exceeds {} MiB", MAX_USES >> 20));
                }
                put(name, bytes)?;
                continue;
            }
            if *name != "icon.png" && !source {
                crate::content::check_path(name)?;
            }
            check_file(name, 0, || Ok(*bytes)).map_err(|e| e.to_string())?;
            put(name, bytes)?;
        }
        let bytes = zip.finish().map_err(err)?.into_inner();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&bytes)).map_err(err)?;
        Self::read_zip(&mut archive)?;
        Ok(bytes)
    }
}

/// A content entry that cannot be safely loaded as data.
#[derive(Debug)]
pub enum ContentFileError {
    UnsupportedType(String),
    Executable(String),
    Read {
        name: String,
        source: std::io::Error,
    },
}

impl std::fmt::Display for ContentFileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedType(name) => {
                write!(f, "{name}: unsupported file type in a content mod")
            }
            Self::Executable(name) => {
                write!(f, "{name}: unsupported executable file in a content mod")
            }
            Self::Read { name, source } => write!(f, "{name}: {source}"),
        }
    }
}

impl std::error::Error for ContentFileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// The shared content-file boundary. Refuse type/mode before opening a file,
/// then inspect its header even when its name has no executable extension.
pub(crate) fn check_file<R: Read>(
    name: &str,
    mode: u32,
    open: impl FnOnce() -> std::io::Result<R>,
) -> Result<(), ContentFileError> {
    if !matches!(mode & 0o170000, 0 | 0o100000) {
        return Err(ContentFileError::UnsupportedType(name.into()));
    }
    let extension = name
        .rsplit(['/', '\\'])
        .next()
        .and_then(|n| n.rsplit_once('.'));
    let executable = extension.is_some_and(|(_, ext)| {
        [
            "wasm", "exe", "dll", "so", "dylib", "class", "jar", "com", "bat", "cmd", "ps1",
        ]
        .iter()
        .any(|kind| ext.eq_ignore_ascii_case(kind))
    });
    if executable || mode & 0o111 != 0 {
        return Err(ContentFileError::Executable(name.into()));
    }
    let error = |source| ContentFileError::Read {
        name: name.into(),
        source,
    };
    let mut file = open().map_err(error)?;
    let mut header = [0; 4];
    let mut read = 0;
    while read < header.len() {
        let size = file.read(&mut header[read..]).map_err(error)?;
        if size == 0 {
            break;
        }
        read += size;
    }
    let executable = matches!(
        &header,
        b"\0asm"
            | b"\x7fELF"
            | b"\xfe\xed\xfa\xce"
            | b"\xce\xfa\xed\xfe"
            | b"\xfe\xed\xfa\xcf"
            | b"\xcf\xfa\xed\xfe"
            | b"\xca\xfe\xba\xbe"
            | b"\xbe\xba\xfe\xca"
    ) || header.starts_with(b"MZ")
        || (header.starts_with(b"#!") && header[2] != b'[');
    if executable {
        return Err(ContentFileError::Executable(name.into()));
    }
    Ok(())
}

fn check_folder_contents(root: &Path, files: &[(String, u64)]) -> Result<(), String> {
    // Opening thousands of freshly staged files serially can dominate Play on Windows.
    if !cfg!(windows) || files.len() < 256 {
        return files
            .iter()
            .try_for_each(|(name, _)| check_folder_file(root, name));
    }
    let workers = std::thread::available_parallelism().map_or(1, usize::from);
    check_folder_parallel(root, files, workers.min(16).min(files.len() / 128))
}

fn check_folder_parallel(
    root: &Path,
    files: &[(String, u64)],
    readers: usize,
) -> Result<(), String> {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    // Claim files in walk order. Stop issuing work on refusal, but let in-flight
    // checks finish: an earlier file can still determine the error we report.
    let next = AtomicUsize::new(0);
    let check = || loop {
        let index = next.fetch_add(1, Relaxed);
        let (name, _) = files.get(index)?;
        if let Err(error) = check_folder_file(root, name) {
            next.store(files.len(), Relaxed);
            return Some((index, error));
        }
    };
    std::thread::scope(|scope| {
        // The caller drains the same queue even if no worker can start.
        let jobs: Vec<_> = (1..readers)
            .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, check).ok())
            .collect();
        check()
            .into_iter()
            .chain(jobs.into_iter().filter_map(|job| job.join().unwrap()))
            .min_by_key(|(index, _)| *index)
            .map_or(Ok(()), |(_, error)| Err(error))
    })
}

/// Refuses the project folder's file `name` unless it is a regular file a package may carry.
pub fn check_folder_file(root: &Path, name: &str) -> Result<(), String> {
    let path = root.join(name);
    let metadata = std::fs::symlink_metadata(&path).map_err(|e| format!("{name}: {e}"))?;
    let mode = if metadata.is_file() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            metadata.mode()
        }
        #[cfg(not(unix))]
        {
            0
        }
    } else {
        0o120000
    };
    check_file(name, mode, || std::fs::File::open(&path)).map_err(|e| e.to_string())
}

/// What `run` returns for each of `items`, in their order, several at a time: checking a
/// `mod.wasm` takes a core about 0.15 s, and a launch reads every installed package.
pub fn run_together<T: Sync, R: Send>(items: &[T], run: impl Fn(&T) -> R + Sync) -> Vec<R> {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    // Each reader holds a whole module, up to `MAX_WASM`.
    const MOST: usize = 8;
    let readers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MOST)
        .min(items.len());
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        loop {
            let index = next.fetch_add(1, Relaxed);
            let Some(item) = items.get(index) else {
                return done;
            };
            done.push((index, run(item)));
        }
    };
    let mut done = std::thread::scope(|scope| {
        // The caller drains the same queue even if no worker can start.
        let jobs: Vec<_> = (1..readers)
            .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok())
            .collect();
        let mut done = work();
        for job in jobs {
            done.extend(job.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        }
        done
    });
    done.sort_unstable_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

/// The `.hmod` files and mod folders in `dir`, by name.
pub fn find(dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = read
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "hmod") || p.join(MANIFEST).is_file())
        .collect();
    found.sort();
    found
}

#[cfg(test)]
mod tests;
