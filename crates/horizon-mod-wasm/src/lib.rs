//! The runtime for wasm mods. Packages declaring `[wasm]` are grouped by their `[dependencies]`
//! (the same model as native mods: required and optional, semver on `horizon-mod.toml`
//! versions, one library copy shared by its dependents). Every refusal names its reason for the
//! Mods page.

// Link the bridge into the SDK's second DLL without exposing it to wasm guests.
#[cfg(all(windows, feature = "sdk-render"))]
use mod_render as _;

mod calls;
mod client_packets;
pub mod compile_budget;
#[cfg(all(test, unix))]
mod compile_budget_tests;
mod compile_child;
#[cfg(feature = "test-copy-probe")]
pub mod copy_probe;
#[cfg(feature = "runtime-fixture")]
pub mod fixture;
pub mod link;
mod load_times;
mod module_cache;
pub use compile_child::compile_child;
mod prepared;
mod registration_capabilities;
mod runtime;
// Why this thread's last guest call answered nothing, for the generated proxies' errors.
use horizon_mod_package::manifest::UsedCalls;
use runtime::{LoadCallFailure, take_refusal as wasm_call_refusal};
#[allow(
    dead_code,
    unused_variables,
    unused_mut,
    unsafe_op_in_unsafe_fn,
    clippy::all
)]
pub(crate) mod boundary {
    include!(concat!(env!("OUT_DIR"), "/wire_host_generated.rs"));
}
pub use runtime::{CallClass, WasmHandler, WasmMod};
mod published_hooks;

#[cfg(any(test, feature = "test-copy-probe"))]
pub mod test_log;
#[cfg(test)]
mod test_stack;

pub(crate) trait NoAnswer {
    fn no_answer() -> Self;
}
impl<T: Default> NoAnswer for T {
    fn no_answer() -> Self {
        T::default()
    }
}
pub(crate) fn call_refused<E: From<(mod_api::Identifier, String)>>() -> E {
    E::from((
        mod_api::Identifier::parse("horizon:wasm_mod").expect("valid constant identifier"),
        "the mod's call didn't run".into(),
    ))
}

/// A hook a wasm mod may name but cannot be served yet: the load refuses by
/// name with the reason, as `alter_ground`'s inline check does, never a
/// silent skip past a subscription nothing would ever call.
pub(crate) fn native_only_hook(name: &str) -> Option<&'static str> {
    match name {
        // Stage 4a of arismoko/horizon#792 ships the general entity tick's native dispatch
        // only; the wasm adapter is stage 4b.
        "general_entity_tick" => Some(
            "general_entity_tick: general entity ticks are not yet available to wasm mods (the wasm adapter is #792's stage 4b)",
        ),
        // `http_get` is granted by a loaded native package's `[native] http`, which a wasm
        // package cannot declare: a wasm mod is refused the call and never answered.
        "http_response" => Some(
            "http_response: HTTP requests are native-only (`http_get` needs a native package's `[native] http`)",
        ),
        "client_http_response" => Some(
            "client_http_response: HTTP requests are native-only (`http_get` needs a native package's `[native] http`)",
        ),
        "client_session_joined" => Some(
            "client_session_joined: session joins are native-only (`session_join` needs a native package's `[native] session_join`)",
        ),
        "websocket_event" => Some(
            "websocket_event: WebSockets are native-only (`websocket_open` needs a native package's `[native] websocket`)",
        ),
        _ => None,
    }
}

use horizon_mod_package::dependencies;
use horizon_mod_package::manifest::Manifest;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

/// One wasm mod as installed: its manifest and its checked `mod.wasm`.
pub struct WasmPackage {
    pub manifest: Manifest,
    pub module: Vec<u8>,
}

/// By mod id, the API's calls its package says it uses (`uses.json`).
type UsesById = BTreeMap<String, UsedCalls>;

/// Why a wasm mod doesn't load, for the Mods page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// A required dependency isn't installed.
    MissingDependency { dependency: String, version: String },
    /// The installed version of a required dependency doesn't fit.
    OtherVersion {
        dependency: String,
        version: String,
        installed: String,
    },
    /// The shared native/wasm resolver refused the dependency graph.
    DependencyOrder { reason: String },
    /// A dependency's installed `mod.wasm` isn't the one this mod was linked against.
    LinkedAgainst { dependency: String },
    /// Members of one group were built with different toolchains.
    Toolchain { found: String, group: String },
    /// A dependency of this mod was refused, so its group can't link.
    DependencyRefused { dependency: String },
    /// The mod declares engine internals, which wasm cannot access.
    Internals,
    /// The package's `mod.wasm` failed its checks.
    Package(String),
    /// The group could not instantiate, initialize or run.
    Runtime(String),
    /// The configured compilation setting or its file could not be applied.
    CompileSetting(compile_budget::SettingError),
    /// A module exceeded the compilation budget, without poisoning its cache.
    CompileTimeout {
        member: String,
        budget: compile_budget::CompileBudget,
    },
    /// Compilation could not run with its required deadline.
    CompileUnavailable {
        member: String,
        budget: compile_budget::CompileBudget,
        why: String,
    },
    /// The mod was compiled against another generated boundary core: the transport's rules or
    /// a hand-written codec changed, or it predates calls by name.
    Layout { built: u64, game: u64 },
    /// The mod calls or answers `call` (`Owner::method`), which this game changed (`changed`) or
    /// doesn't have: it was built against another version of that call. A missing call may be one
    /// this game dropped or one added after it, and the package records nothing that says which.
    Call { call: String, changed: bool },
    /// The mod imports `call` (`Owner::method`), a call wasm mods may no longer make (the system
    /// clipboard). A build with this game's mod API has no such call for wasm, so a mod that still
    /// uses it fails to compile and must drop the call.
    Denied { call: String },
    /// Two mods of one linked group were built against different mod APIs.
    MixedGroup { first: String, second: String },
    /// The game has no shared Rust standard library beside its executable.
    NoStd,
    /// The group's mods declare more memory (`wasm_memory_mib`) than this instance's cap.
    Memory {
        group: String,
        declared_mib: u32,
        cap_mib: u32,
    },
    /// A running group trapped or exhausted a resource limit.
    Stopped,
    /// Another thread owns a group whose import is running native code.
    Busy,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingDependency {
                dependency,
                version,
            } => {
                write!(
                    f,
                    "needs {dependency} {version}, which isn't installed: install {dependency}, or remove this mod"
                )
            }
            Self::OtherVersion {
                dependency,
                version,
                installed,
            } => {
                write!(
                    f,
                    "needs {dependency} {version}, but {installed} is installed: install a version of {dependency} that fits"
                )
            }
            Self::DependencyOrder { reason } => write!(f, "{reason}"),
            Self::LinkedAgainst { dependency } => {
                write!(f, "built against another build of {dependency}")
            }
            Self::Toolchain { found, group } => {
                write!(f, "built with {found}, its dependencies with {group}")
            }
            Self::DependencyRefused { dependency } => {
                write!(f, "its dependency {dependency} didn't load")
            }
            Self::Internals => write!(f, "internals access is native-only"),
            Self::Package(why) => write!(f, "{why}"),
            Self::Runtime(why) => write!(f, "{why}"),
            Self::CompileSetting(why) => write!(f, "{why}"),
            Self::CompileTimeout { member, budget } => {
                write!(f, "{member}: compilation time limit exceeded: {budget}")
            }
            Self::CompileUnavailable {
                member,
                budget,
                why,
            } => write!(
                f,
                "{member}: cannot enforce compilation budget {budget}: {why}; restore a private writable .horizon-cache/wasm directory and a working compiler executable"
            ),
            Self::Layout { .. } => write!(
                f,
                "built for another version of the mod API's transport; rebuild it (a wasm mod built before calls were linked by name needs one rebuild)"
            ),
            Self::Call {
                call,
                changed: true,
            } => write!(
                f,
                "built against another version of `{call}`, which this game changed: rebuild it"
            ),
            Self::Call {
                call,
                changed: false,
            } => write!(
                f,
                "calls `{call}`, which this game doesn't have: it was built for an older or newer game and needs a build for this one"
            ),
            Self::Denied { call } => write!(
                f,
                "imports `{call}`, which wasm mods may no longer use: rebuild it with this game's mod API, without calling it"
            ),
            Self::MixedGroup { first, second } => write!(
                f,
                "{first} and {second} share a linked group but were built against different mod APIs: rebuild them together"
            ),
            Self::NoStd => write!(f, "this game has no wasm standard library member"),
            Self::Memory {
                group,
                declared_mib,
                cap_mib,
            } => write!(
                f,
                "wasm group {group} declares {declared_mib} MiB of memory (wasm_memory_mib), above this instance's cap of {cap_mib} MiB (wasm.memory_cap_mib in horizon-mods.txt)"
            ),
            Self::Stopped => write!(f, "stopped after a trap or resource limit"),
            Self::Busy => write!(f, "its wasm group is busy"),
        }
    }
}

impl Refusal {
    pub(crate) fn from_link(error: link::LinkError) -> Self {
        let module_file = |member: String| {
            member
                .strip_prefix("lib")
                .and_then(|name| name.strip_suffix(".so"))
                .filter(|name| *name != "std")
                .map_or_else(
                    || "horizon-wasm-std.wasm".to_owned(),
                    |id| format!("{id}:mod.wasm"),
                )
        };
        match error {
            link::LinkError::CompileTimeout { member, budget } => Self::CompileTimeout {
                member: module_file(member),
                budget,
            },
            link::LinkError::CompileUnavailable {
                member,
                budget,
                why,
            } => Self::CompileUnavailable {
                member: module_file(member),
                budget,
                why,
            },
            other => Self::Runtime(other.to_string()),
        }
    }
}

impl std::error::Error for Refusal {}

/// Splits the packages into groups: each mod with everything it depends on, transitively;
/// two mods sharing a dependency share its group, so a library has one copy. A mod whose
/// required dependency is missing, or whose linked hashes or toolchain disagree, is refused
/// with every mod depending on it.
///
/// A dependency on one of the `native` mods this game runs (and no wasm mod of that id) is on the
/// other target: it is reached through the game, never linked, so it adds no member and no link
/// edge. The game's joint resolution of both targets still checks its version and orders it.
///
/// `failed` were loaded before and failed then: refused again, with their reason.
fn groups(
    packages: &[WasmPackage],
    side: horizon_mod_package::manifest::Side,
    native: &[&Manifest],
    failed: &[(String, Refusal)],
) -> (Vec<Vec<usize>>, Vec<(String, Refusal)>) {
    let by_id: BTreeMap<&str, usize> = packages
        .iter()
        .enumerate()
        .map(|(i, p)| (p.manifest.id.as_str(), i))
        .collect();
    let mut refused: BTreeMap<usize, Refusal> = BTreeMap::new();
    let elsewhere = |id: &str| !by_id.contains_key(id) && native.iter().any(|m| m.id == id);
    let declared: Vec<_> = packages
        .iter()
        .map(|p| {
            let mut declared = dependencies::from_manifest(&p.manifest.dependencies, side);
            declared.retain(|dependency| !elsewhere(&dependency.id));
            declared
        })
        .collect();
    // Engine internals are native-only. A mod dependency's internals stay inside the group.
    for (i, package) in packages.iter().enumerate() {
        if !package.manifest.internals.is_empty() {
            refused.insert(i, Refusal::Internals);
        }
        if let Some((_, why)) = failed.iter().find(|(id, _)| *id == package.manifest.id) {
            refused.insert(i, why.clone());
        }
    }
    propagate_refusals(&declared, &by_id, &mut refused);
    // Physical library ordering cannot be dropped or reversed by a manifest
    // dispatch override. Joint host validation owns version/rule checks; the
    // actual linked hashes and toolchains are still checked below.
    let order = loop {
        let active: Vec<_> = (0..packages.len())
            .filter(|i| !refused.contains_key(i))
            .collect();
        let inputs: Vec<_> = active
            .iter()
            .map(|&i| dependencies::Mod {
                id: &packages[i].manifest.id,
                version: &packages[i].manifest.version,
                has_api: true,
                code: true,
                dependencies: &declared[i],
            })
            .collect();
        match dependencies::resolve_links(&inputs) {
            Ok(resolution) => {
                break resolution
                    .order
                    .into_iter()
                    .map(|i| active[i])
                    .collect::<Vec<_>>();
            }
            Err(error) => {
                let reason = error.to_string();
                let owners: Vec<&str> = match &error {
                    dependencies::Error::Cycle { mods } => {
                        mods.iter().map(String::as_str).collect()
                    }
                    dependencies::Error::Duplicate(id) => vec![id],
                    dependencies::Error::Manifest { owner, .. }
                    | dependencies::Error::Missing { owner, .. }
                    | dependencies::Error::NoApi { owner, .. }
                    | dependencies::Error::CargoConflict { owner, .. }
                    | dependencies::Error::Version { owner, .. }
                    | dependencies::Error::Incompatible { owner, .. } => vec![owner],
                };
                for &i in &active {
                    if owners.contains(&packages[i].manifest.id.as_str()) {
                        let refusal = unmet(&error, &declared[i]).unwrap_or_else(|| {
                            Refusal::DependencyOrder {
                                reason: reason.clone(),
                            }
                        });
                        refused.insert(i, refusal);
                    }
                }
                propagate_refusals(&declared, &by_id, &mut refused);
            }
        }
    };

    for (i, package) in packages.iter().enumerate() {
        let wasm = package
            .manifest
            .wasm
            .as_ref()
            .expect("a wasm package declares [wasm]");
        for id in declared[i].iter().map(|dependency| &dependency.id) {
            let Some(&d) = by_id.get(id.as_str()) else {
                continue;
            };
            let dep = packages[d]
                .manifest
                .wasm
                .as_ref()
                .expect("a wasm package declares [wasm]");
            if wasm
                .linked()
                .get(id)
                .is_some_and(|hash| hash != dep.sha512())
            {
                refused.entry(i).or_insert(Refusal::LinkedAgainst {
                    dependency: id.clone(),
                });
            }
            if dep.toolchain() != wasm.toolchain() {
                refused.entry(i).or_insert(Refusal::Toolchain {
                    found: wasm.toolchain().into(),
                    group: dep.toolchain().into(),
                });
            }
        }
    }
    propagate_refusals(&declared, &by_id, &mut refused);
    // Union-find over the dependency edges of the mods that stay.
    let mut parent: Vec<usize> = (0..packages.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for (i, dependencies) in declared
        .iter()
        .enumerate()
        .filter(|(i, _)| !refused.contains_key(i))
    {
        for id in dependencies.iter().map(|dependency| &dependency.id) {
            if let Some(&d) = by_id.get(id.as_str()).filter(|d| !refused.contains_key(d)) {
                let (a, b) = (root(&mut parent, i), root(&mut parent, d));
                parent[a] = b;
            }
        }
    }
    let mut by_root: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in (0..packages.len()).filter(|i| !refused.contains_key(i)) {
        by_root.entry(root(&mut parent, i)).or_default().push(i);
    }
    let groups = by_root
        .into_values()
        .map(|members| {
            order
                .iter()
                .copied()
                .filter(|i| members.contains(i))
                .collect()
        })
        .collect();
    let refused = refused
        .into_iter()
        .map(|(i, r)| (packages[i].manifest.id.clone(), r))
        .collect();
    (groups, refused)
}

/// The refusal of the mod that `error` says lacks a library: missing, or another version. `declared` are
/// that mod's dependencies.
fn unmet(error: &dependencies::Error, declared: &[dependencies::Dependency]) -> Option<Refusal> {
    match error {
        dependencies::Error::Missing { target, .. } => {
            let declared = declared.iter().find(|d| d.id == *target)?;
            Some(Refusal::MissingDependency {
                dependency: target.clone(),
                version: declared.requirement.to_string(),
            })
        }
        dependencies::Error::Version {
            target,
            version,
            requirement,
            ..
        } => Some(Refusal::OtherVersion {
            dependency: target.clone(),
            version: requirement.clone(),
            installed: version.clone(),
        }),
        _ => None,
    }
}

/// The mod of `installed` that `error`, from the game's resolution over all of them, leaves without a library
/// it needs: what the next [`load_installed`] gets as `failed`. `None` for any other error.
pub fn without_library(
    error: &dependencies::Error,
    installed: &[&Manifest],
    side: horizon_mod_package::manifest::Side,
) -> Option<(String, Refusal)> {
    let (dependencies::Error::Missing { owner, .. } | dependencies::Error::Version { owner, .. }) =
        error
    else {
        return None;
    };
    let manifest = installed.iter().find(|m| m.id == *owner)?;
    let declared = dependencies::from_manifest(&manifest.dependencies, side);
    Some((owner.clone(), unmet(error, &declared)?))
}

/// The mod that `error` says lacks one of `refused`: installed, but out itself. Mods without code reach the
/// game's resolution only, so this is where one learns that a mod it needs is out.
pub fn needs_refused(
    error: &dependencies::Error,
    refused: &[(String, Refusal)],
) -> Option<(String, Refusal)> {
    let dependencies::Error::Missing { owner, target, .. } = error else {
        return None;
    };
    refused.iter().any(|(id, _)| id == target).then(|| {
        let dependency = target.clone();
        (owner.clone(), Refusal::DependencyRefused { dependency })
    })
}

/// A refused mod takes its dependents with it, until nothing changes.
fn propagate_refusals(
    declared: &[Vec<dependencies::Dependency>],
    by_id: &BTreeMap<&str, usize>,
    refused: &mut BTreeMap<usize, Refusal>,
) {
    loop {
        let before = refused.len();
        for (i, dependencies) in declared.iter().enumerate() {
            if refused.contains_key(&i) {
                continue;
            }
            if let Some(id) = dependencies
                .iter()
                .map(|dependency| &dependency.id)
                .find(|id| {
                    by_id
                        .get(id.as_str())
                        .is_some_and(|d| refused.contains_key(d))
                })
            {
                refused.insert(
                    i,
                    Refusal::DependencyRefused {
                        dependency: id.clone(),
                    },
                );
            }
        }
        if refused.len() == before {
            break;
        }
    }
}

struct Status {
    refused: Vec<(String, Refusal)>,
    live: Vec<(String, WasmMod)>,
}

impl Status {
    fn refusal(&self, id: &str) -> Option<Refusal> {
        self.refused
            .iter()
            .find(|(owner, _)| owner == id)
            .map(|(_, why)| why.clone())
            .or_else(|| {
                self.live
                    .iter()
                    .find(|(owner, _)| owner == id)
                    .and_then(|(_, module)| module.is_stopped().then_some(Refusal::Stopped))
            })
    }
}

static STATUS: OnceLock<Status> = OnceLock::new();

/// Report through the initialized game logger and the server owner's stdout.
/// A closed console pipe must not turn a mod refusal into a panic.
fn report_refusal(target: &str, (id, why): &(String, Refusal), stdout: &mut impl std::io::Write) {
    log::warn!("{target} mod {id} refused: {why}");
    let _ = writeln!(stdout, "{target} mod {id} refused: {why}");
}

/// The wasm mods refused at startup, each with its reason, for the Mods page.
pub fn refused() -> &'static [(String, Refusal)] {
    STATUS.get().map_or(&[], |status| &status.refused)
}

/// The current startup refusal or live trap/limit status, for a Mods-page entry.
pub fn refusal(id: &str) -> Option<Refusal> {
    STATUS.get()?.refusal(id)
}

/// Loads the wasm mods selected by the actual startup arguments, at startup. Until [`Loaded::publish`],
/// nothing of it is final: a mod that then fails [`Loaded::initialize`], or that the game's resolution finds
/// without a library ([`without_library`]), is named in `failed` of the next call, which refuses it and everything that needs it, on either target.
/// `player_dir` is the client's already resolved options directory, not the shared game/cache
/// directory. Dedicated startup reads properties in its game directory instead.
///
/// `running` are the native code mods this game runs. A wasm mod may depend on one of them, and
/// one of them on a wasm mod: such a dependency crosses targets and is never linked. A native mod
/// whose wasm dependency is refused here is refused too (and so are the wasm mods depending on it),
/// so [`Loaded::refused`] can name native ids: the host leaves those out of its dispatch list.
///
/// `off` are the native code mods compiled in but switched off: they provide nothing, but one without a
/// library it needs is refused as well, since it could be switched on while the game runs.
pub fn load_installed(
    launch: &horizon_mod_package::selection::LaunchArguments,
    player_dir: &Path,
    running: &[&Manifest],
    off: &[&Manifest],
    failed: &[(String, Refusal)],
) -> (Loaded, horizon_mod_package::selection::StartupPackages) {
    let game_dir = &launch.context.game_dir;
    let dev = &launch.context.dev_mods;
    let budget = compile_budget::CompileBudget::read(launch, player_dir);
    let mut cache = module_cache::ModuleCache::new(game_dir.join(module_cache::CACHE_DIR));
    if let Ok(budget) = budget.as_ref() {
        cache.budget = *budget;
    }
    let mod_list = horizon_mod_package::mod_list::ModList::load(game_dir);
    let memory_cap_mib = mod_list.wasm_memory_cap();
    let enabled = mod_list.enabled;
    let packages_timer = load_times::timer(load_times::Phase::Packages);
    let installed: Vec<_> =
        horizon_mod_package::find(&game_dir.join(horizon_mod_package::mod_list::DIR))
            .into_iter()
            .chain(horizon_mod_package::find(
                &game_dir.join(horizon_mod_package::mod_list::NATIVE_DIR),
            ))
            .chain(dev.iter().cloned())
            .collect();
    let reads = horizon_mod_package::selection::StartupPackages::read(&installed);
    let mut refused: Vec<_> = reads
        .errors(&installed)
        .filter(|(id, _)| enabled.contains(id) || !dev.is_empty())
        .map(|(id, why)| (id, Refusal::Package(why)))
        .collect();
    let native: Vec<_> =
        horizon_mod_package::find(&game_dir.join(horizon_mod_package::mod_list::NATIVE_DIR))
            .into_iter()
            .chain(horizon_mod_package::find(
                &game_dir.join(horizon_mod_package::mod_list::DIR),
            ))
            .chain(std::env::current_exe().ok().into_iter().flat_map(|exe| {
                horizon_mod_package::find(
                    &exe.with_file_name(horizon_mod_package::mod_list::NATIVE_DIR),
                )
            }))
            .chain(dev.iter().cloned())
            .filter_map(|path| match reads.get(&path) {
                Some(Ok(package)) if package.is_native() => Some(package.clone()),
                Some(_) => None,
                None => horizon_mod_package::Package::read(&path)
                    .ok()
                    .filter(horizon_mod_package::Package::is_native)
                    .map(std::sync::Arc::new),
            })
            .collect();
    let mut uses = UsesById::new();
    let mut selected_wasm = Vec::new();
    let selected: Vec<_> = horizon_mod_package::selection::content_packages_with_snapshot(
        game_dir,
        &enabled,
        dev,
        Some(&reads),
    )
    .filter(|selected| selected.package.manifest.wasm.is_some())
    .filter(|selected| {
        if let Some(reason) = native.iter().find_map(|library| {
            horizon_mod_package::layouts::mixed_refusal(&selected.package, library)
        }) {
            refused.push((
                selected.package.manifest.id.clone(),
                Refusal::Package(reason),
            ));
            return false;
        }
        selected_wasm.push(selected.package.clone());
        true
    })
    .collect();
    let modules = horizon_mod_package::manifest::run_together(&selected, |selected| {
        let module = selected.package.wasm(&selected.path)?;
        Ok((
            module,
            horizon_mod_package::Package::used_calls(&selected.path),
        ))
    });
    let packages: Vec<WasmPackage> = selected
        .into_iter()
        .zip(modules)
        .filter_map(|(selected, module)| match module {
            Ok((module, used)) => {
                if let Some(used) = used {
                    uses.insert(selected.package.manifest.id.clone(), wrapped(used));
                }
                Some(WasmPackage {
                    manifest: selected.package.manifest.clone(),
                    module,
                })
            }
            Err(why) => {
                refused.push((selected.package.manifest.id.clone(), Refusal::Package(why)));
                None
            }
        })
        .collect();
    drop(packages_timer);
    let mut loaded = match budget {
        Err(why) => Loaded {
            refused: packages
                .into_iter()
                .map(|package| (package.manifest.id, Refusal::CompileSetting(why.clone())))
                .collect(),
            ..Loaded::default()
        },
        Ok(_) => {
            let std = std::env::current_exe()
                .ok()
                .and_then(|exe| std::fs::read(exe.with_file_name("horizon-wasm-std.wasm")).ok());
            load_available_std(
                std.as_deref(),
                packages,
                &uses,
                Some(&cache),
                memory_cap_mib,
                launch.installation_side(),
                running,
                failed,
            )
        }
    };
    // Installed, but out itself: not a missing one.
    for (_, why) in &mut loaded.refused {
        if let Refusal::MissingDependency { dependency, .. } = why
            && refused.iter().any(|(id, _)| id == dependency)
        {
            *why = Refusal::DependencyRefused {
                dependency: std::mem::take(dependency),
            };
        }
    }
    refused.append(&mut loaded.refused);
    // A running native mod built against another layout of a selected wasm library's types is
    // refused here, at load: the build checked the packages it saw, not the ones this launch has.
    let mut mismatched = failed_native(running, failed);
    for dependent in native
        .iter()
        .filter(|p| running.iter().any(|m| m.id == p.manifest.id))
    {
        if mismatched
            .iter()
            .any(|(id, _)| *id == dependent.manifest.id)
        {
            continue;
        }
        if let Some(reason) = selected_wasm
            .iter()
            .find_map(|library| horizon_mod_package::layouts::mixed_refusal(dependent, library))
        {
            mismatched.push((dependent.manifest.id.clone(), Refusal::Package(reason)));
        }
    }
    let across = loaded.refuse_across(running, &refused, mismatched, launch.installation_side());
    loaded.refused_across = across.iter().map(|(id, _)| id.clone()).collect();
    refused.extend(across);
    // The rest of `failed`: native mods switched off, and mods without code.
    for (id, why) in failed {
        if !refused.iter().any(|(out, _)| out == id) {
            if off.iter().any(|m| m.id == *id) {
                loaded.refused_across.push(id.clone());
            } else {
                loaded.refused_content.push(id.clone());
            }
            refused.push((id.clone(), why.clone()));
        }
    }
    loaded.refused = refused;
    (loaded, reads)
}

/// Those of `failed` that are native mods.
fn failed_native(running: &[&Manifest], failed: &[(String, Refusal)]) -> Vec<(String, Refusal)> {
    (failed.iter())
        .filter(|(id, _)| running.iter().any(|m| m.id == *id))
        .cloned()
        .collect()
}

struct LoadedMember {
    manifest: Manifest,
    module: WasmMod,
}

/// Loaded wasm entries are installed in the same dispatch list as native entries.
#[derive(Default)]
pub struct Loaded {
    members: Vec<LoadedMember>,
    pub refused: Vec<(String, Refusal)>,
    /// The ids in `refused` refused because a dependency on the other target was: native mods,
    /// and wasm mods depending on them. The joint resolution must not see them as installed.
    pub refused_across: Vec<String>,
    /// The ids in `refused` of mods without code.
    refused_content: Vec<String>,
}

// Isolated dispatch has no published snapshot to borrow static IDs from. Retain
// each distinct ID once, without charging the bounded Wire decoder string table.
fn isolated_dispatch_id(mut id: String) -> &'static str {
    use std::hash::{BuildHasher, RandomState};
    use std::sync::LazyLock;

    struct Id {
        value: String,
        next: OnceLock<Box<Id>>,
    }
    static HASH: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    static IDS: [OnceLock<Box<Id>>; 256] = [const { OnceLock::new() }; 256];

    let mut slot = &IDS[HASH.hash_one(&id) as usize % IDS.len()];
    loop {
        if let Some(known) = slot.get() {
            if known.value == id {
                return &known.value;
            }
            slot = &known.next;
        } else {
            // Another load may have filled the slot between the read and set.
            let entry = Box::new(Id {
                value: id,
                next: OnceLock::new(),
            });
            match slot.set(entry) {
                Ok(()) => return &slot.get().unwrap().value,
                Err(entry) => id = entry.value,
            }
        }
    }
}

impl Loaded {
    /// Surviving packages in the same order as their dispatch entries.
    pub fn manifests(&self) -> impl ExactSizeIterator<Item = &Manifest> {
        self.members.iter().map(|member| &member.manifest)
    }

    /// Take the dispatch entries for an isolated load without publishing process status.
    pub fn into_mods(self) -> Vec<mod_api::ModEntry> {
        self.members
            .into_iter()
            .map(|member| {
                let id = isolated_dispatch_id(member.manifest.id);
                mod_api::ModEntry::wasm(id, Box::new(member.module))
            })
            .collect()
    }

    /// Names every refusal in the log and on the console. Call once, when this load is final or the start
    /// stops with it.
    pub fn report(&self, native: &[&Manifest]) {
        let mut stdout = std::io::stdout().lock();
        for refused in &self.refused {
            let native = self.refused_across.contains(&refused.0)
                && native.iter().any(|m| m.id == refused.0);
            let target = if native {
                "native"
            } else if self.refused_content.contains(&refused.0) {
                "content"
            } else {
                "wasm"
            };
            report_refusal(target, refused, &mut stdout);
        }
    }

    /// Makes this the run's wasm mods: what the Mods page and the content filter read. Call once, when
    /// [`Self::initialize`] refused nothing.
    pub fn publish(self) -> Vec<mod_api::ModEntry> {
        load_times::report(self.members.len());
        self.publish_to(&STATUS)
    }

    fn publish_to(self, status: &'static OnceLock<Status>) -> Vec<mod_api::ModEntry> {
        let snapshot = Status {
            refused: self.refused,
            live: self
                .members
                .into_iter()
                .map(|member| (member.manifest.id, member.module))
                .collect(),
        };
        assert!(status.set(snapshot).is_ok(), "wasm load already published");
        status
            .get()
            .unwrap()
            .live
            .iter()
            .map(|(id, module)| mod_api::ModEntry::wasm(id, Box::new(module.clone())))
            .collect()
    }

    /// Gives the loaded mods the final inventory, before the dispatch list is installed. Returns the mods
    /// that failed: neither they nor what needs them may run.
    pub fn initialize(
        &self,
        inventory: &[mod_api::PackageInfo],
    ) -> Result<(), Vec<(String, Refusal)>> {
        let _timer = load_times::timer(load_times::Phase::Initialize);
        let mut refused = Vec::new();
        for LoadedMember { manifest, module } in &self.members {
            // A group shares one instance: once one member stopped it, the others didn't fail themselves.
            if module.is_stopped() && !refused.is_empty() {
                continue;
            }
            if module
                .call(
                    CallClass::Load,
                    boundary::Frame::default(),
                    mod_api::wire::INIT,
                    None,
                    |w| w.put(inventory),
                    |_| Ok(()),
                )
                .is_none()
            {
                module.disable();
                refused.push((
                    manifest.id.clone(),
                    Refusal::Runtime("initialization failed".into()),
                ));
            }
        }
        if refused.is_empty() {
            Ok(())
        } else {
            Err(refused)
        }
    }

    /// Refuses, until nothing changes, each running code mod (one of the `native` mods or a
    /// loaded wasm mod) whose required dependency was `refused` or is refused by this pass. Within
    /// one target that already happened; this carries a refusal across targets, so a native mod
    /// whose wasm library didn't load stays out, and so does a wasm mod depending on that native
    /// mod. The wasm mods it refuses leave `self` without stopping their group (a library
    /// linked with one of them keeps running; nothing calls the refused member again); the native
    /// ids are only returned.
    ///
    /// `refused` are this loader's refusals, of wasm packages. `seed` are native mods refused
    /// directly (a layout mismatch, a missing library); they are returned first.
    fn refuse_across(
        &mut self,
        native: &[&Manifest],
        refused: &[(String, Refusal)],
        seed: Vec<(String, Refusal)>,
        side: horizon_mod_package::manifest::Side,
    ) -> Vec<(String, Refusal)> {
        let mut out = seed;
        loop {
            // A wasm refusal naming a running native mod's id (another package claiming it)
            // doesn't refuse that native mod.
            let off = |id: &str| {
                let wasm_refused = refused.iter().any(|(refused, _)| refused == id)
                    && !native.iter().any(|m| m.id == id);
                wasm_refused || out.iter().any(|(refused, _)| refused == id)
            };
            let next = native
                .iter()
                .copied()
                .chain(self.manifests())
                .filter(|manifest| !off(&manifest.id))
                .find_map(|manifest| {
                    dependencies::from_manifest(&manifest.dependencies, side)
                        .into_iter()
                        .find(|dependency| !dependency.optional && off(&dependency.id))
                        .map(|dependency| {
                            (
                                manifest.id.clone(),
                                Refusal::DependencyRefused {
                                    dependency: dependency.id,
                                },
                            )
                        })
                });
            let Some(next) = next else {
                break;
            };
            out.push(next);
        }
        // Not `disable`: that stops the whole linked group, the library too.
        self.members
            .retain(|member| !out.iter().any(|(id, _)| *id == member.manifest.id));
        out
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the start's inputs, each from another source"
)]
fn load_available_std(
    std: Option<&[u8]>,
    packages: Vec<WasmPackage>,
    uses: &UsesById,
    cache: Option<&module_cache::ModuleCache>,
    memory_cap_mib: u32,
    side: horizon_mod_package::manifest::Side,
    native: &[&Manifest],
    failed: &[(String, Refusal)],
) -> Loaded {
    match std {
        Some(std) => load_with_cache(
            std,
            packages,
            uses,
            cache,
            memory_cap_mib,
            side,
            native,
            failed,
        ),
        None => Loaded {
            refused: packages
                .into_iter()
                .map(|p| (p.manifest.id, Refusal::NoStd))
                .collect(),
            ..Loaded::default()
        },
    }
}

/// Loads `packages` with wasm32's whole 4 GiB as the groups' memory cap.
pub fn load(std_member: &[u8], packages: Vec<WasmPackage>) -> Loaded {
    load_with_cache(
        std_member,
        packages,
        &UsesById::new(),
        None,
        horizon_mod_package::manifest::MAX_WASM_MEMORY_MIB,
        horizon_mod_package::manifest::Side::Both,
        &[],
        &[],
    )
}

/// A group's memory, in MiB: the largest any member declares, else 1 GiB, within the instance's
/// cap. A declaration above the cap refuses the group, naming it and both numbers.
fn group_memory(manifests: &[&Manifest], cap_mib: u32) -> Result<u32, Refusal> {
    match manifests
        .iter()
        .filter_map(|manifest| manifest.wasm_memory_mib)
        .max()
    {
        Some(declared_mib) if declared_mib > cap_mib => Err(Refusal::Memory {
            group: manifests
                .iter()
                .map(|manifest| manifest.id.as_str())
                .collect::<Vec<_>>()
                .join("+"),
            declared_mib,
            cap_mib,
        }),
        Some(declared_mib) => Ok(declared_mib),
        None => Ok(runtime::DEFAULT_GROUP_MEMORY_MIB.min(cap_mib)),
    }
}

/// `used` with the calls the mod makes through the API's own functions. A denied call isn't
/// changed: a mod whose text field can copy stays loaded, as when it doesn't name the call.
fn wrapped(used: UsedCalls) -> UsedCalls {
    let denied = horizon_mod_package::manifest::WASM_DENIED_CALLS;
    used.with_wrapped(boundary::WRAPPERS.iter().map(|(item, calls)| {
        let changing = calls.iter().filter(|call| !denied.contains(call));
        (*item, changing)
    }))
}

/// What the group's mods use together, or `None` when one of them doesn't say.
fn group_uses<'a>(uses: &UsesById, ids: impl Iterator<Item = &'a str>) -> Option<UsedCalls> {
    let mut all = UsedCalls::default();
    for id in ids {
        all.add(uses.get(id)?);
    }
    Some(all)
}

/// A member that didn't link for want of a function no member has (`LinkError::Unresolved`),
/// when it depends on a native mod: a module built calling that library's code (its crate in
/// `Cargo.toml`) fails this way, since a wasm mod and a native one never link
/// (horizon-rust/horizon#27537). The symbol doesn't say which crate it came from, so the
/// refusal names the native libraries as the likely cause, and only for a function import
/// (`env.`), not for another namespace's (`wasi_snapshot_preview1.`).
fn unresolved_across_targets(
    why: Refusal,
    manifests: &[(&str, &Manifest)],
    native: &[&Manifest],
    side: horizon_mod_package::manifest::Side,
) -> Refusal {
    let Refusal::Runtime(text) = &why else {
        return why;
    };
    let Some((_, manifest)) = manifests
        .iter()
        .find(|(name, _)| text.starts_with(&format!("{name}: imports env.")))
    else {
        return why;
    };
    let libraries: Vec<&str> = dependencies::from_manifest(&manifest.dependencies, side)
        .into_iter()
        .filter(|dependency| manifests.iter().all(|(_, m)| m.id != dependency.id))
        .filter_map(|dependency| native.iter().find(|m| m.id == dependency.id))
        .map(|library| library.id.as_str())
        .collect();
    if libraries.is_empty() {
        return why;
    }
    let (named, are) = match libraries.as_slice() {
        [one] => ((*one).to_owned(), "is a native mod"),
        many => (many.join(", "), "are native mods"),
    };
    Refusal::Runtime(format!(
        "{text}. {} depends on {named}, which {are}: if it was built calling that code (the \
         library's crate in Cargo.toml), rebuild it without the crate, since a wasm mod can't \
         call a native mod's code. It reaches the library through the game: content by id, \
         mod_api capabilities, and capabilities whose handler trait is marked \
         #[mod_api::extension]",
        manifest.id,
    ))
}

/// The name a mod's module has in its group.
fn member_name(manifest: &Manifest) -> String {
    format!("lib{}.so", manifest.id)
}

/// Reads std, then every group's modules in the groups' order, all of them together.
fn read_groups(
    engine: &wasmtime::Engine,
    std_member: &[u8],
    packages: &[WasmPackage],
    groups: &[Vec<usize>],
    cache: Option<&module_cache::ModuleCache>,
) -> Vec<Result<link::Layout, link::LinkError>> {
    let grouped = || groups.iter().flatten().map(|&i| &packages[i]);
    let names: Vec<_> = grouped().map(|p| member_name(&p.manifest)).collect();
    let mut members = vec![link::Member {
        name: "libstd.so",
        module: std_member,
    }];
    members.extend(grouped().zip(&names).map(|(package, name)| link::Member {
        name,
        module: &package.module,
    }));
    link::Layout::read_together(engine, &members, cache)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the start's inputs, each from another source"
)]
fn load_with_cache(
    std_member: &[u8],
    packages: Vec<WasmPackage>,
    uses: &UsesById,
    cache: Option<&module_cache::ModuleCache>,
    memory_cap_mib: u32,
    side: horizon_mod_package::manifest::Side,
    native: &[&Manifest],
    failed: &[(String, Refusal)],
) -> Loaded {
    let (groups, refused) = groups(&packages, side, native, failed);
    let mut loaded = Loaded {
        refused,
        ..Loaded::default()
    };
    let engine = match runtime::engine() {
        Ok(engine) => engine,
        Err(error) => {
            loaded.refused.extend(
                packages
                    .into_iter()
                    .map(|p| (p.manifest.id, Refusal::Runtime(error.to_string()))),
            );
            return loaded;
        }
    };
    // A group that asks for too much memory, or a start without groups, reads no modules.
    let (mut fitting, mut memory) = (Vec::new(), Vec::new());
    for group in groups {
        let manifests: Vec<_> = group.iter().map(|&i| &packages[i].manifest).collect();
        match group_memory(&manifests, memory_cap_mib) {
            Ok(mib) => {
                fitting.push(group);
                memory.push(mib);
            }
            Err(why) => loaded
                .refused
                .extend(manifests.iter().map(|m| (m.id.clone(), why.clone()))),
        }
    }
    let groups = fitting;
    if groups.is_empty() {
        return loaded;
    }
    // Most groups are one mod and std, so reading the modules of one group at a time would leave
    // the other cores idle.
    let mut layouts = read_groups(&engine, std_member, &packages, &groups, cache).into_iter();
    let std_layout = layouts.next().expect("std is read first");
    // Each package belongs to at most one group. Take it when that group links.
    let mut packages: Vec<_> = packages.into_iter().map(Some).collect();
    for (indices, memory_mib) in groups.into_iter().zip(memory) {
        // All of the group's, also past a bad one: the next group's follow.
        let mut read = vec![std_layout.clone()];
        read.extend(layouts.by_ref().take(indices.len()));
        let mut members = vec![link::Member {
            name: "libstd.so",
            module: std_member,
        }];
        let package = |i: usize| packages[i].as_ref().expect("disjoint wasm groups");
        let names: Vec<_> = indices
            .iter()
            .map(|&i| member_name(&package(i).manifest))
            .collect();
        members.extend(indices.iter().zip(&names).map(|(&i, name)| link::Member {
            name,
            module: &package(i).module,
        }));
        let manifests: Vec<_> = indices
            .iter()
            .zip(&names)
            .map(|(&i, name)| (name.as_str(), &package(i).manifest))
            .collect();
        let used = group_uses(uses, manifests.iter().map(|(_, m)| m.id.as_str()));
        let result = read
            .into_iter()
            .collect::<Result<_, _>>()
            .map_err(Refusal::from_link)
            .and_then(|layouts| {
                WasmMod::instantiate_using(&engine, memory_mib, &members, layouts, used.as_ref())
            })
            .map_err(|why| unresolved_across_targets(why, &manifests, native, side))
            .and_then(|mods| {
                if mods.len() != indices.len() {
                    return Err(Refusal::Runtime("missing mod boundary exports".into()));
                }
                let _timer = load_times::timer(load_times::Phase::Subscribe);
                let mut checked = Vec::new();
                for (mut module, &index) in mods.into_iter().zip(&indices) {
                    let subscriptions: mod_api::wire::SubscribedAnswer = module
                        .call_at_load(boundary::Frame::default(), boundary::SUBSCRIBED, |_| {}, |r| {
                            r.take()
                        })
                        .map_err(|failure| {
                            Refusal::Runtime(match failure {
                                LoadCallFailure::Failed(why) => {
                                    format!("`Hooks::subscribed` call failed: {why}")
                                }
                                LoadCallFailure::Undecodable(why) => {
                                    format!(
                                        "`Hooks::subscribed` call answered broken subscription data: {why}"
                                    )
                                }
                            })
                        })?;
                    registration_capabilities::check(&subscriptions)?;
                    let hooks: Vec<String> =
                        subscriptions.iter().map(|(name, ..)| name.clone()).collect();
                    if hooks.iter().any(|name| name == "client_packet_body") {
                        let member = package(index);
                        let packets = client_packets::selection(&member.module)
                            .map_err(|why| Refusal::Runtime(format!("{}: {why}", member.manifest.id)))?;
                        module.set_client_packets(packets);
                    }
                    if let Some(call) = module.changed_subscription("Hooks", &hooks) {
                        return Err(Refusal::Call {
                            call,
                            changed: true,
                        });
                    }
                    module
                        .check_prepared_hooks(
                            &subscriptions
                                .iter()
                                .map(|(name, _, _)| boundary::hook_id(name))
                                .collect::<Vec<_>>(),
                        )
                        .map_err(Refusal::Runtime)?;
                    let names: Vec<String> = subscriptions
                        .iter()
                        .map(|(name, _, _)| name.clone())
                        .collect();
                    module.listeners = subscriptions
                        .into_iter()
                        .filter_map(|(name, priority, receive_cancelled)| {
                            boundary::hook_id(&name).map(|hook| mod_api::Listener {
                                hook: Some(hook),
                                priority,
                                receive_cancelled,
                            })
                        })
                        .collect::<Vec<_>>()
                        .leak();
                    // The ground provider runs on the worldgen workers, a contract wasm lacks yet.
                    if names.iter().any(|name| name == "alter_ground") {
                        return Err(Refusal::Runtime(
                        "alter_ground: worldgen ground providers are not yet available to wasm mods"
                            .into(),
                    ));
                    }
                    // A hook the wasm side cannot serve yet refuses the load by
                    // name with its reason, never a silent skip past a dead
                    // subscription.
                    if let Some(reason) = names.iter().find_map(|name| native_only_hook(name)) {
                        return Err(Refusal::Runtime(reason.into()));
                    }
                    module.subscribed = boundary::subscriptions_of("wasm mod", names);
                    checked.push(module);
                }
                Ok(checked)
            });
        match result {
            Ok(mods) => {
                for (module, i) in mods.into_iter().zip(indices) {
                    let manifest = packages[i].take().unwrap().manifest;
                    loaded.members.push(LoadedMember { manifest, module });
                }
            }
            Err(why) => loaded.refused.extend(
                indices
                    .into_iter()
                    .map(|i| (packages[i].take().unwrap().manifest.id, why.clone())),
            ),
        }
    }
    loaded
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Groups with no native mod running beside them.
    fn groups(
        packages: &[WasmPackage],
        side: horizon_mod_package::manifest::Side,
    ) -> (Vec<Vec<usize>>, Vec<(String, Refusal)>) {
        super::groups(packages, side, &[], &[])
    }

    #[test]
    fn a_wasm_mod_using_the_general_entity_tick_is_refused_by_name() {
        // The reason names the hook and the follow-up, as `alter_ground`'s
        // inline refusal does; nothing else the API names refuses here.
        let reason = native_only_hook("general_entity_tick").unwrap();
        assert!(reason.starts_with("general_entity_tick:"));
        assert!(reason.contains("stage 4b"));
        assert_eq!(native_only_hook("entity_tick_pre"), None);
        assert_eq!(native_only_hook("alter_ground"), None);
    }

    #[test]
    fn a_wasm_mod_answering_http_responses_is_refused_by_name() {
        // `http_get`'s grant is a compiled native package's `[native] http`, which no wasm
        // package has: its answer hook is native-only too.
        let reason = native_only_hook("http_response").unwrap();
        assert!(reason.starts_with("http_response:"));
    }

    #[test]
    fn missing_std_reports_mod_and_reason_to_console_and_logger() {
        use crate::test_log::{CAPTURE, capture_logs};
        capture_logs();
        let mut console = Vec::new();
        let loaded = load_available_std(
            None,
            vec![package("missing_std_mod", "1.0.0", "", 'a', "t", "")],
            &UsesById::new(),
            None,
            horizon_mod_package::manifest::MAX_WASM_MEMORY_MIB,
            horizon_mod_package::manifest::Side::Both,
            &[],
            &[],
        );
        assert!(loaded.members.is_empty());
        assert!(matches!(loaded.refused[0].1, Refusal::NoStd));
        report_refusal("wasm", &loaded.refused[0], &mut console);
        let expected =
            "wasm mod missing_std_mod refused: this game has no wasm standard library member";
        assert_eq!(String::from_utf8(console).unwrap(), format!("{expected}\n"));
        assert!(
            CAPTURE
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|line| line == expected)
        );
    }

    #[test]
    #[ignore = "daily"]
    fn repeated_development_paths_are_refused() {
        const CHILD_ROOT: &str = "HORIZON_DUPLICATE_DEV_TEST_ROOT";
        let Some(root) = std::env::var_os(CHILD_ROOT) else {
            // Relocate the harness so its standard-library lookup and native discovery
            // cannot touch the real build output. The loader's global install is child-only.
            let executable = std::env::current_exe().unwrap();
            let root = tempfile::tempdir_in(executable.parent().unwrap()).unwrap();
            let harness = root.path().join("duplicate-dev-test");
            std::fs::hard_link(executable, &harness).unwrap();
            std::fs::write(
                root.path().join("horizon-wasm-std.wasm"),
                b"\0asm\x01\0\0\0",
            )
            .unwrap();
            let status = std::process::Command::new(harness)
                .args([
                    "--exact",
                    "tests::repeated_development_paths_are_refused",
                    "--ignored",
                    "--nocapture",
                ])
                .env(CHILD_ROOT, root.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        };
        let root = std::path::PathBuf::from(root);
        let path = root.join("duplicate_dev");
        std::fs::create_dir(&path).unwrap();
        let module = wat::parse_str(
            r#"(module (@custom "dylink.0" "\01\04\00\00\00\00")
                (func (export "horizon_layout"))
                (func (export "horizon_in"))
                (func (export "horizon_hook")))"#,
        )
        .unwrap();
        std::fs::write(path.join("mod.wasm"), &module).unwrap();
        std::fs::write(
            path.join("horizon-mod.toml"),
            format!(
                "id='duplicate_dev'\nname='Duplicate'\nversion='1.0.0'\napi='0.2'\ncapabilities=['registries']\n[wasm]\nsha512='{}'\ntoolchain='test'\nbuilt_with='test'\n",
                horizon_mod_package::manifest::sha512_of(&module)
            ),
        )
        .unwrap();
        let argument = path.to_str().unwrap().to_owned();
        let launch = horizon_mod_package::selection::LaunchArguments::parse(
            [
                "--dev-mod".to_owned(),
                argument.clone(),
                "--dev-mod".to_owned(),
                argument,
            ]
            .into_iter(),
            &root,
            &root,
            None,
        )
        .unwrap();
        let (loaded, _) = load_installed(&launch, &root, &[], &[], &[]);
        assert!(loaded.members.is_empty());
        assert_eq!(loaded.refused.len(), 2);
        assert!(loaded.refused.iter().all(|(id, refusal)| {
            id == "duplicate_dev" && matches!(refusal, Refusal::DependencyOrder { .. })
        }));
    }

    #[test]
    fn installed_wasm_mixin_refuses_by_name() {
        let root = std::env::temp_dir().join(format!("wasm-mixin-{}", std::process::id()));
        let package = root.join("bad_mixin");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("horizon-mod.toml"), format!(
            "id = 'bad_mixin'\nname = 'Bad mixin'\nversion = '1.0.0'\napi = '0.2'\ncapabilities = ['registries']\n[wasm]\nsha512 = '{}'\ntoolchain = 'test'\nbuilt_with = 'test'\n[[native.mixin]]\nid = 'patch'\ntarget = 'game::tick'\nkind = 'HEAD'\nhelper = 'src/patch.rs'\n", "a".repeat(128)
        )).unwrap();
        let launch = horizon_mod_package::selection::LaunchArguments::parse(
            ["--dev-mod".to_owned(), package.to_str().unwrap().to_owned()].into_iter(),
            &root,
            &root,
            None,
        )
        .unwrap();
        let (loaded, _) = load_installed(&launch, &root, &[], &[], &[]);
        assert!(
            loaded.refused.iter().any(|(id, reason)| id == "bad_mixin"
                && reason
                    .to_string()
                    .contains("only [native] tables compile game code")),
            "{:?}",
            loaded.refused
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn load_refuses_prepared_subscription_without_exports() {
        crate::test_stack::on_guest_stack(|| {
            let std =
                wat::parse_str(r#"(module (@custom "dylink.0" "\01\04\00\00\00\00"))"#).unwrap();
            let mut subscriptions = mod_api::wire::Writer::new();
            subscriptions.put(&vec![("can_equip".to_owned(), 0i32, false)]);
            let stores = subscriptions
                .bytes()
                .iter()
                .enumerate()
                .map(|(i, b)| format!("i32.const {} i32.const {b} i32.store8 ", 1024 + i))
                .collect::<String>();
            let mut package = package("missing_prepared", "1.0.0", "", 'a', "t", "");
            package.module = wat::parse_str(format!(
                r#"(module
                (@custom "dylink.0" "\01\04\00\00\00\00")
                (import "env" "memory" (memory 1))
                (func (export "horizon_layout") (result i64) i64.const {})
                (func (export "horizon_in") (param i32) (result i32) i32.const 512)
                (func (export "horizon_hook") (param i32) (result i64) {})
            )"#,
                *mod_api::wire::LAYOUT,
                crate::calls::answering::<&str>(
                    &[],
                    &format!(
                        "{stores} i64.const {}",
                        (1024u64 << 32) | subscriptions.bytes().len() as u64
                    )
                )
            ))
            .unwrap();
            let loaded = load(&std, vec![package]);
            assert!(loaded.members.is_empty());
            assert_eq!(loaded.refused.len(), 1);
            let reason = loaded.refused[0].1.to_string();
            assert!(
                reason.contains("can_equip") && reason.contains("prepare_can_equip"),
                "{reason}"
            );
        });
    }

    /// The minimal std member a hand-written guest links against.
    fn subscription_std() -> Vec<u8> {
        wat::parse_str(r#"(module (@custom "dylink.0" "\01\04\00\00\00\00"))"#).unwrap()
    }

    /// A guest answering `CALLS` as a current mod and running `body` for every other
    /// hook, with the given `horizon_layout`.
    fn subscription_guest(layout: u64, body: &str) -> Vec<u8> {
        wat::parse_str(format!(
            r#"(module
                (@custom "dylink.0" "\01\04\00\00\00\00")
                (import "env" "memory" (memory 1))
                (func (export "horizon_layout") (result i64) i64.const {layout})
                (func (export "horizon_in") (param i32) (result i32) i32.const 512)
                (func (export "horizon_hook") (param i32) (result i64) {})
            )"#,
            crate::calls::answering::<&str>(&[], body),
        ))
        .unwrap()
    }

    #[test]
    fn undecodable_subscriptions_are_broken_data_not_outdated() {
        crate::test_stack::on_guest_stack(|| {
            // Four 0xff bytes: a list length no buffer of that size can hold.
            let stores = [0xffu8; 4]
                .iter()
                .enumerate()
                .map(|(i, b)| format!("i32.const {} i32.const {b} i32.store8 ", 1024 + i))
                .collect::<String>();
            let mut package = package("garbage_subscriptions", "1.0.0", "", 'b', "t", "");
            package.module = subscription_guest(
                *mod_api::wire::LAYOUT,
                &format!("{stores} i64.const {}", (1024u64 << 32) | 4),
            );
            let loaded = load(&subscription_std(), vec![package]);
            assert!(loaded.members.is_empty());
            assert_eq!(loaded.refused.len(), 1);
            assert!(matches!(loaded.refused[0].1, Refusal::Runtime(_)));
            let reason = loaded.refused[0].1.to_string();
            assert!(reason.contains("`Hooks::subscribed`"), "{reason}");
            assert!(reason.contains("broken subscription data"), "{reason}");
            assert!(!reason.contains("rebuild"), "{reason}");
        });
    }

    #[test]
    fn a_trapping_subscription_call_names_the_call_and_the_trap() {
        crate::test_stack::on_guest_stack(|| {
            let mut package = package("trapping_subscriptions", "1.0.0", "", 'c', "t", "");
            package.module = subscription_guest(*mod_api::wire::LAYOUT, "unreachable");
            let loaded = load(&subscription_std(), vec![package]);
            assert!(loaded.members.is_empty());
            assert_eq!(loaded.refused.len(), 1);
            assert!(matches!(loaded.refused[0].1, Refusal::Runtime(_)));
            let reason = loaded.refused[0].1.to_string();
            assert!(
                reason.contains("`Hooks::subscribed` call failed"),
                "{reason}"
            );
            assert!(reason.contains("unreachable"), "{reason}");
            assert!(!reason.contains("broken subscription data"), "{reason}");
            assert!(!reason.contains("rebuild"), "{reason}");
        });
    }

    #[test]
    fn a_layout_mismatch_still_advises_rebuilding() {
        crate::test_stack::on_guest_stack(|| {
            let mut package = package("outdated_layout", "1.0.0", "", 'd', "t", "");
            package.module = subscription_guest(*mod_api::wire::LAYOUT ^ 1, "i64.const 0");
            let loaded = load(&subscription_std(), vec![package]);
            assert!(loaded.members.is_empty());
            assert_eq!(loaded.refused.len(), 1);
            assert!(matches!(loaded.refused[0].1, Refusal::Layout { .. }));
            let reason = loaded.refused[0].1.to_string();
            assert!(reason.contains("rebuild it"), "{reason}");
        });
    }

    fn package(
        id: &str,
        version: &str,
        deps: &str,
        sha: char,
        toolchain: &str,
        linked: &str,
    ) -> WasmPackage {
        let text = format!(
            "id = \"{id}\"\nname = \"{id}\"\nversion = \"{version}\"\napi = \"0.2\"\ncapabilities = [\"registries\"]\n\n[dependencies]\n{deps}\n[wasm]\nsha512 = \"{}\"\ntoolchain = \"{toolchain}\"\nbuilt_with = \"test\"\n{linked}",
            sha.to_string().repeat(128)
        );
        WasmPackage {
            manifest: Manifest::parse(&text).unwrap(),
            module: Vec::new(),
        }
    }

    fn declaring(id: &str, sha: char, memory_mib: Option<u32>) -> WasmPackage {
        let mut package = package(id, "1.0.0", "", sha, "t", "");
        package.manifest.wasm_memory_mib = memory_mib;
        package
    }

    #[test]
    fn a_group_takes_its_largest_declared_memory_within_the_instance_cap() {
        let library = declaring("big_lib", 'a', Some(2048));
        let addon = declaring("addon", 'b', Some(1536));
        let plain = declaring("plain", 'c', None);
        let group = |members: &[&WasmPackage]| -> Result<u32, Refusal> {
            let manifests: Vec<_> = members.iter().map(|p| &p.manifest).collect();
            group_memory(&manifests, 4096)
        };
        assert_eq!(group(&[&plain]).unwrap(), 1024);
        assert_eq!(group(&[&library, &addon, &plain]).unwrap(), 2048);
        assert_eq!(group_memory(&[&plain.manifest], 512).unwrap(), 512);
    }

    #[test]
    fn a_declared_need_above_the_instance_cap_refuses_the_group_at_load_by_name() {
        let loaded = load_with_cache(
            b"",
            vec![
                declaring("big_lib", 'a', Some(2048)),
                package("addon", "1.0.0", "big_lib = \"1\"\n", 'b', "t", ""),
            ],
            &UsesById::new(),
            None,
            1024,
            horizon_mod_package::manifest::Side::Both,
            &[],
            &[],
        );
        assert!(loaded.members.is_empty());
        let mut refused: Vec<_> = loaded
            .refused
            .iter()
            .map(|(id, why)| format!("{id}: {why}"))
            .collect();
        refused.sort();
        let why = "wasm group big_lib+addon declares 2048 MiB of memory (wasm_memory_mib), above this instance's cap of 1024 MiB (wasm.memory_cap_mib in horizon-mods.txt)";
        assert_eq!(
            refused,
            [format!("addon: {why}"), format!("big_lib: {why}")]
        );
    }

    #[test]
    fn a_group_with_bad_modules_leaves_the_next_group_its_own() {
        crate::test_stack::on_guest_stack(|| {
            let shared = r#"(module (@custom "dylink.0" "\01\04\00\00\00\00"))"#;
            let shared = wat::parse_str(shared).unwrap();
            let with = |id: &str, depends: &str, sha: char, module: &[u8]| {
                let mut package = package(id, "1.0.0", depends, sha, "t", "");
                package.module = module.to_vec();
                package
            };
            let loaded = load(
                &shared,
                vec![
                    with("bad_lib", "", 'a', b"bad"),
                    with(
                        "addon",
                        "bad_lib = \"1\"\n",
                        'b',
                        &wat::parse_str("(module)").unwrap(),
                    ),
                    with("other", "", 'c', &shared),
                ],
            );
            let why = |id: &str| {
                let (_, why) = loaded.refused.iter().find(|(out, _)| out == id).unwrap();
                why.to_string()
            };
            assert!(
                why("bad_lib").contains("libbad_lib.so"),
                "{}",
                why("bad_lib")
            );
            assert_eq!(why("addon"), why("bad_lib"));
            // It linked, and only has no mod in it.
            assert!(
                why("other").contains("missing mod boundary exports"),
                "{}",
                why("other")
            );
        });
    }

    #[test]
    fn a_start_without_a_group_that_fits_reads_no_modules() {
        let dir = tempfile::tempdir().unwrap();
        let std = wat::parse_str(r#"(module (@custom "dylink.0" "\01\04\00\00\00\00"))"#).unwrap();
        let entries = |packages: Vec<WasmPackage>| {
            let cache = module_cache::ModuleCache::new(dir.path().join("wasm"));
            let loaded = load_with_cache(
                &std,
                packages,
                &UsesById::new(),
                Some(&cache),
                1024,
                horizon_mod_package::manifest::Side::Both,
                &[],
                &[],
            );
            assert!(loaded.members.is_empty());
            std::fs::read_dir(dir.path().join("wasm")).unwrap().count()
        };
        assert_eq!(entries(Vec::new()), 0);
        assert_eq!(entries(vec![declaring("big", 'a', Some(2048))]), 0);
        crate::test_stack::on_guest_stack(|| {
            let mut fits = declaring("fits", 'b', None);
            fits.module = std.clone();
            assert_eq!(
                entries(vec![fits]),
                1,
                "std and the mod have the same bytes"
            );
        });
    }

    fn ids(packages: &[WasmPackage], groups: &[Vec<usize>]) -> Vec<Vec<String>> {
        groups
            .iter()
            .map(|g| g.iter().map(|&i| packages[i].manifest.id.clone()).collect())
            .collect()
    }

    #[test]
    fn mods_sharing_a_library_share_one_group_in_dependency_order() {
        let packages = vec![
            package("b", "1.0.0", "lib = \"^1\"", 'b', "t", ""),
            package("lib", "1.2.0", "", 'a', "t", ""),
            package("e", "1.0.0", "lib = \"^1\"", 'c', "t", ""),
            package("alone", "1.0.0", "", 'd', "t", ""),
        ];
        let (groups, refused) = groups(&packages, horizon_mod_package::manifest::Side::Both);
        assert!(refused.is_empty());
        assert_eq!(
            ids(&packages, &groups),
            [vec!["lib", "b", "e"], vec!["alone"]]
        );
    }

    #[test]
    fn bundle_ties_and_cycle_refusals_match_the_native_resolver() {
        let packages = vec![
            package("z", "1", "lib = '^1'", 'b', "t", ""),
            package("lib", "1.2", "", 'a', "t", ""),
            package("a", "1", "lib = '^1'", 'c', "t", ""),
        ];
        let (group, refused) = groups(&packages, horizon_mod_package::manifest::Side::Both);
        assert!(refused.is_empty());
        assert_eq!(ids(&packages, &group), [vec!["lib", "z", "a"]]);
        let declared: Vec<_> = packages
            .iter()
            .map(|p| {
                dependencies::from_manifest(
                    &p.manifest.dependencies,
                    horizon_mod_package::manifest::Side::Both,
                )
            })
            .collect();
        let native: Vec<_> = packages
            .iter()
            .zip(&declared)
            .map(|(p, dependencies)| dependencies::Mod {
                id: &p.manifest.id,
                version: &p.manifest.version,
                has_api: true,
                code: true,
                dependencies,
            })
            .collect();
        assert_eq!(group[0], dependencies::resolve(&native).unwrap().order);
        let cyclic = vec![
            package("a", "1", "b = '^1'", 'a', "t", ""),
            package("b", "1", "a = '^1'", 'b', "t", ""),
            package("user", "1", "a = '^1'", 'c', "t", ""),
            package("free", "1", "", 'd', "t", ""),
        ];
        let (group, refused) = groups(&cyclic, horizon_mod_package::manifest::Side::Both);
        assert_eq!(ids(&cyclic, &group), [vec!["free"]]);
        assert!(
            matches!(&refused[0].1, Refusal::DependencyOrder { reason } if reason.contains("a -> b -> a"))
        );
        assert!(matches!(&refused[1].1, Refusal::DependencyOrder { .. }));
        assert!(matches!(&refused[2].1, Refusal::DependencyRefused { .. }));
    }

    #[test]
    fn a_missing_required_dependency_refuses_the_mod_and_its_dependents() {
        let packages = vec![
            package("lib", "2.0.0", "", 'a', "t", ""),
            package("b", "1.0.0", "missing = \"^1\"", 'b', "t", ""),
            package(
                "e",
                "1.0.0",
                "b = \"^1\"\nextra = { version = \"^1\", optional = true }",
                'c',
                "t",
                "",
            ),
        ];
        let (groups, refused) = groups(&packages, horizon_mod_package::manifest::Side::Both);
        assert_eq!(ids(&packages, &groups), [vec!["lib"]]);
        assert_eq!(
            refused,
            [
                (
                    "b".to_string(),
                    Refusal::MissingDependency {
                        dependency: "missing".into(),
                        version: "^1".into()
                    }
                ),
                (
                    "e".to_string(),
                    Refusal::DependencyRefused {
                        dependency: "b".into()
                    }
                ),
            ]
        );
    }

    #[test]
    fn declared_internals_refuse_the_mod_and_its_dependents() {
        let packages = vec![
            package(
                "deep",
                "1.0.0",
                "",
                'a',
                "t",
                "[[internals]]\npath = \"Game::world\"\nkind = \"field\"\nhash = \"h\"\n",
            ),
            package("user", "1.0.0", "deep = \"^1\"", 'b', "t", ""),
            package("typed", "1.0.0", "", 'c', "t", ""),
        ];
        let (groups, refused) = groups(&packages, horizon_mod_package::manifest::Side::Both);
        assert_eq!(ids(&packages, &groups), [vec!["typed"]]);
        assert_eq!(
            refused,
            [
                ("deep".to_string(), Refusal::Internals),
                (
                    "user".to_string(),
                    Refusal::DependencyRefused {
                        dependency: "deep".into()
                    }
                ),
            ]
        );
        assert_eq!(
            Refusal::Internals.to_string(),
            "internals access is native-only"
        );
    }

    #[test]
    fn another_build_of_a_dependency_or_toolchain_is_refused() {
        let linked = format!("[wasm.linked]\nlib = \"{}\"\n", "f".repeat(128));
        let packages = vec![
            package("lib", "1.0.0", "", 'a', "t", ""),
            package("b", "1.0.0", "lib = \"^1\"", 'b', "t", &linked),
            package("e", "1.0.0", "lib = \"^1\"", 'c', "other", ""),
        ];
        let (_, refused) = groups(&packages, horizon_mod_package::manifest::Side::Both);
        assert_eq!(
            refused,
            [
                (
                    "b".to_string(),
                    Refusal::LinkedAgainst {
                        dependency: "lib".into()
                    }
                ),
                (
                    "e".to_string(),
                    Refusal::Toolchain {
                        found: "other".into(),
                        group: "t".into()
                    }
                ),
            ]
        );
    }

    fn native(id: &str, version: &str, deps: &str) -> Manifest {
        Manifest::parse(&format!(
            "id = '{id}'\nname = '{id}'\nversion = '{version}'\napi = '0.2'\ncapabilities = ['registries']\n[dependencies]\n{deps}\n[native]\ngame = '26.3'\nhorizon = '{}'\nmixins = '{}'\n",
            "a".repeat(40),
            "b".repeat(40)
        ))
        .unwrap()
    }

    #[test]
    fn an_addon_on_a_wasm_library_and_a_native_one_links_only_the_wasm_one() {
        // AE2 is a wasm library, Mekanism a native one: a wasm bridge between them joins AE2's
        // group and reaches Mekanism through the game.
        let mekanism = native("mekanism", "10.1.0", "");
        let packages = vec![
            package(
                "bridge",
                "1.0.0",
                "ae2 = '^1'\nmekanism = '^10'",
                'b',
                "t",
                "",
            ),
            package("ae2", "1.2.0", "", 'a', "t", ""),
            package("jei_like", "1.0.0", "mekanism = '^10'", 'c', "t", ""),
        ];
        let side = horizon_mod_package::manifest::Side::Both;
        let (found, refused) = super::groups(&packages, side, &[&mekanism], &[]);
        assert!(refused.is_empty(), "{refused:?}");
        assert_eq!(
            ids(&packages, &found),
            [vec!["ae2", "bridge"], vec!["jei_like"]],
            "the native library is no member of any group"
        );
        // Without Mekanism running, its dependents are refused by name and the rest loads.
        let (found, refused) = super::groups(&packages, side, &[], &[]);
        assert_eq!(ids(&packages, &found), [vec!["ae2"]]);
        assert_eq!(
            refused,
            [
                (
                    "bridge".to_string(),
                    Refusal::MissingDependency {
                        dependency: "mekanism".into(),
                        version: "^10".into()
                    }
                ),
                (
                    "jei_like".to_string(),
                    Refusal::MissingDependency {
                        dependency: "mekanism".into(),
                        version: "^10".into()
                    }
                ),
            ]
        );
    }

    #[test]
    fn a_wasm_mod_of_a_native_mods_id_is_the_one_linked() {
        // Ids are unique across targets (the joint resolution refuses a duplicate): within the
        // wasm groups a wasm package of that id is the dependency, never skipped.
        let lib = native("lib", "1.0.0", "");
        let packages = vec![
            package("addon", "1.0.0", "lib = '^1'", 'b', "t", ""),
            package("lib", "1.0.0", "", 'a', "t", ""),
        ];
        let (found, refused) = super::groups(
            &packages,
            horizon_mod_package::manifest::Side::Both,
            &[&lib],
            &[],
        );
        assert!(refused.is_empty());
        assert_eq!(ids(&packages, &found), [vec!["lib", "addon"]]);
    }

    #[test]
    fn a_refusal_crosses_targets_through_required_dependencies() {
        crate::test_stack::on_guest_stack(|| {
            // `wasm_lib` is refused (another transport layout). The native `native_addon` needs it,
            // and the wasm `wasm_addon` needs `native_addon`: both stay out. `native_soft` only
            // wants `wasm_lib` optionally and `native_free` needs nothing, so they run.
            let mut wasm_lib = package("wasm_lib", "1.0.0", "", 'a', "t", "");
            wasm_lib.module = subscription_guest(*mod_api::wire::LAYOUT ^ 1, "i64.const 0");
            // `wasm_addon` also links the wasm `good_lib`, which loads: one group.
            let mut wasm_addon = package(
                "wasm_addon",
                "1.0.0",
                "native_addon = '^1'\ngood_lib = '^1'",
                'b',
                "t",
                "",
            );
            wasm_addon.module =
                subscription_guest(*mod_api::wire::LAYOUT, "i64.const 4398046511108");
            let mut good_lib = package("good_lib", "1.0.0", "", 'c', "t", "");
            good_lib.module = subscription_guest(*mod_api::wire::LAYOUT, "i64.const 4398046511108");
            let mut independent = package("independent", "1.0.0", "", 'd', "t", "");
            independent.module =
                subscription_guest(*mod_api::wire::LAYOUT, "i64.const 4398046511108");
            let natives = [
                native("native_addon", "1.0.0", "wasm_lib = '^1'"),
                native(
                    "native_soft",
                    "1.0.0",
                    "wasm_lib = { version = '^1', optional = true }",
                ),
                native("native_free", "1.0.0", ""),
            ];
            let running: Vec<_> = natives.iter().collect();
            let side = horizon_mod_package::manifest::Side::Both;
            let mut loaded = load_with_cache(
                &subscription_std(),
                vec![wasm_lib, wasm_addon, good_lib, independent],
                &UsesById::new(),
                None,
                horizon_mod_package::manifest::MAX_WASM_MEMORY_MIB,
                side,
                &running,
                &[],
            );
            assert_eq!(
                loaded
                    .manifests()
                    .map(|m| m.id.as_str())
                    .collect::<Vec<_>>(),
                ["good_lib", "wasm_addon", "independent"],
                "{:?}",
                loaded.refused
            );
            let mut refused = std::mem::take(&mut loaded.refused);
            assert_eq!(refused.len(), 1);
            assert_eq!(refused[0].0, "wasm_lib");
            // Another (wasm) package claiming `native_free`'s id was refused: not `native_free`.
            refused.push(("native_free".into(), Refusal::Internals));
            let across = loaded.refuse_across(&running, &refused, Vec::new(), side);
            assert_eq!(
                across,
                [
                    (
                        "native_addon".to_string(),
                        Refusal::DependencyRefused {
                            dependency: "wasm_lib".into()
                        }
                    ),
                    (
                        "wasm_addon".to_string(),
                        Refusal::DependencyRefused {
                            dependency: "native_addon".into()
                        }
                    ),
                ]
            );
            // The library linked with the refused addon stays loaded, and its group running.
            assert!(!loaded.members[0].module.is_stopped());
            use mod_api::__private::game::Fields;
            let entries = loaded.into_mods();
            let ids: Vec<_> = entries.iter().map(|entry| entry.fields().id).collect();
            assert_eq!(ids, ["good_lib", "independent"]);
        });
    }

    #[test]
    fn retry_publishes_only_survivors_in_dispatch_order_with_live_status() {
        use mod_api::__private::game::Fields;
        crate::test_stack::on_guest_stack(|| {
            static RUN: OnceLock<Status> = OnceLock::new();
            let attempt = |failed: &[(String, Refusal)]| {
                let packages = [("first", 'a'), ("middle", 'b'), ("last", 'c')]
                    .into_iter()
                    .map(|(id, sha)| {
                        let mut guest = package(id, "1.0.0", "", sha, "t", "");
                        let init = if id == "middle" {
                            "unreachable"
                        } else {
                            "i64.const 0"
                        };
                        guest.module = subscription_guest(
                            *mod_api::wire::LAYOUT,
                            &format!(
                                "local.get 0 i32.const {} i32.eq if (result i64) {init} else i64.const 4398046511108 end",
                                mod_api::wire::INIT as i32
                            ),
                        );
                        guest
                    })
                    .collect();
                load_with_cache(
                    &subscription_std(),
                    packages,
                    &UsesById::new(),
                    None,
                    horizon_mod_package::manifest::MAX_WASM_MEMORY_MIB,
                    horizon_mod_package::manifest::Side::Both,
                    &[],
                    failed,
                )
            };
            let failed = attempt(&[]).initialize(&[]).unwrap_err();
            assert_eq!(
                failed,
                [(
                    "middle".into(),
                    Refusal::Runtime("initialization failed".into())
                )]
            );
            let loaded = attempt(&failed);
            loaded.initialize(&[]).unwrap();
            let last = loaded.members[1].module.clone();
            let entries = loaded.publish_to(&RUN);
            let ids: Vec<_> = entries.iter().map(|entry| entry.fields().id).collect();
            assert_eq!(ids, ["first", "last"]);
            let status = RUN.get().unwrap();
            assert_eq!(status.refusal("middle"), Some(failed[0].1.clone()));
            assert_eq!(status.refusal("last"), None);
            last.disable();
            assert_eq!(status.refusal("last"), Some(Refusal::Stopped));
            assert_eq!(status.refusal("first"), None);
        });
    }

    /// Loads as the game's start does: a mod without a library it needs, or that fails its initialization, is
    /// refused in the next round.
    /// The ids that run, on both targets, and each refusal.
    fn started(
        packages: impl Fn() -> Vec<WasmPackage>,
        natives: &[Manifest],
    ) -> (Vec<String>, Vec<String>) {
        let side = horizon_mod_package::manifest::Side::Both;
        let running: Vec<_> = natives.iter().collect();
        let mut failed = Vec::new();
        loop {
            let mut loaded = load_with_cache(
                &subscription_std(),
                packages(),
                &UsesById::new(),
                None,
                horizon_mod_package::manifest::MAX_WASM_MEMORY_MIB,
                side,
                &running,
                &failed,
            );
            let mut refused = std::mem::take(&mut loaded.refused);
            let seed = failed_native(&running, &failed);
            refused.extend(loaded.refuse_across(&running, &refused, seed, side));
            let code: Vec<_> = (loaded.manifests().chain(running.iter().copied()))
                .filter(|m| !refused.iter().any(|(out, _)| *out == m.id))
                .collect();
            if let Err(error) = horizon_mod_package::dependencies::resolve_manifests(
                &code,
                side,
                &Default::default(),
            ) {
                failed.push(without_library(&error, &code, side).expect("only libraries lack"));
                continue;
            }
            if let Err(more) = loaded.initialize(&[]) {
                failed.extend(more);
                continue;
            }
            assert!(loaded.members.iter().all(|m| !m.module.is_stopped()));
            let mut runs: Vec<_> = (loaded.manifests().chain(running.iter().copied()))
                .map(|m| m.id.clone())
                .filter(|id| !refused.iter().any(|(out, _)| out == id))
                .collect();
            runs.sort();
            let mut why: Vec<_> = (refused.iter())
                .map(|(id, why)| format!("{id}: {why}"))
                .collect();
            why.sort();
            return (runs, why);
        }
    }

    #[test]
    fn a_library_that_fails_takes_every_dependent_out_on_both_targets() {
        crate::test_stack::on_guest_stack(|| {
            // No subscriptions; the inventory (`INIT`) is taken with an empty answer, or is a trap.
            let body = |init: &str| {
                format!(
                    "local.get 0 i32.const {} i32.eq if (result i64) {init} else i64.const 4398046511108 end",
                    mod_api::wire::INIT as i32
                )
            };
            let (runs, traps_at_init) = (&*body("i64.const 0"), &*body("unreachable"));
            let guest = |id: &str, deps: &str, sha: char, body: &str| {
                let mut package = package(id, "1.0.0", deps, sha, "t", "");
                package.module = subscription_guest(*mod_api::wire::LAYOUT, body);
                package
            };
            // wasm lib <- wasm; wasm lib <- native <- wasm <- native: over both targets and three steps.
            let natives = [
                native("native_addon", "1.0.0", "lib = '^1'"),
                native("native_last", "1.0.0", "wasm_middle = '^1'"),
                native(
                    "native_soft",
                    "1.0.0",
                    "lib = { version = '^1', optional = true }",
                ),
            ];
            let packages = |lib: Option<&str>| {
                let mut packages = vec![
                    guest("wasm_addon", "lib = '^1'\nother_lib = '^1'", 'b', runs),
                    guest("wasm_middle", "native_addon = '^1'", 'c', runs),
                    guest("other_lib", "", 'd', runs),
                ];
                packages.extend(lib.map(|body| guest("lib", "", 'a', body)));
                packages
            };

            let (all, refused) = started(|| packages(Some(runs)), &natives);
            assert_eq!(all.len(), 7, "{refused:?}");
            assert!(refused.is_empty(), "{refused:?}");

            // The dependents, each named; `other_lib` shared a group with the library and runs.
            let out = [
                "native_addon: its dependency lib didn't load",
                "native_last: its dependency wasm_middle didn't load",
                "wasm_addon: its dependency lib didn't load",
                "wasm_middle: its dependency native_addon didn't load",
            ];
            let (left, refused) = started(|| packages(Some(traps_at_init)), &natives);
            assert_eq!(left, ["native_soft", "other_lib"]);
            assert_eq!(refused[0], "lib: initialization failed");
            assert_eq!(refused[1..], out);

            // A library that isn't there at all: the same, on both targets.
            let (left, refused) = started(|| packages(None), &natives);
            assert_eq!(left, ["native_soft", "other_lib"]);
            let missing = "needs lib ^1, which isn't installed: install lib, or remove this mod";
            assert_eq!(
                refused,
                [
                    format!("native_addon: {missing}"),
                    out[1].to_owned(),
                    format!("wasm_addon: {missing}"),
                    out[3].to_owned(),
                ]
            );

            // One that is too old, for a native mod and a wasm one.
            let old = [
                native("native_lib", "1.0.0", ""),
                native("native_new", "1.0.0", "lib = '^2'"),
            ];
            let (left, refused) = started(
                || {
                    vec![
                        guest("lib", "", 'a', runs),
                        guest("wasm_new", "native_lib = '^2'", 'b', runs),
                    ]
                },
                &old,
            );
            assert_eq!(left, ["lib", "native_lib"]);
            assert_eq!(
                refused,
                [
                    "native_new: needs lib ^2, but 1.0.0 is installed: install a version of lib that fits",
                    "wasm_new: needs native_lib ^2, but 1.0.0 is installed: install a version of native_lib that fits",
                ]
            );
        });
    }

    /// A wasm add-on built calling a native library's code (its crate in `Cargo.toml`) imports a
    /// function no member has: its refusal says the library is native and what reaches it.
    #[test]
    fn an_add_on_calling_a_native_librarys_code_is_told_it_is_native() {
        crate::test_stack::on_guest_stack(|| {
            let importing = |id: &str, deps: &str, module: &str, name: &str| {
                let mut package = package(id, "1.0.0", deps, 'b', "t", "");
                package.module = wat::parse_str(format!(
                    r#"(module
                        (@custom "dylink.0" "\01\04\00\00\00\00")
                        (import "env" "memory" (memory 1))
                        (import "{module}" "{name}" (func (result i32)))
                    )"#
                ))
                .unwrap();
                package
            };
            let calls_library = |id: &str, deps: &str| importing(id, deps, "env", "chemlib_tanks");
            let chemlib = native("chemlib", "1.0.0", "");
            let side = horizon_mod_package::manifest::Side::Both;
            let refused = |packages| {
                load_with_cache(
                    &subscription_std(),
                    packages,
                    &UsesById::new(),
                    None,
                    horizon_mod_package::manifest::MAX_WASM_MEMORY_MIB,
                    side,
                    &[&chemlib],
                    &[],
                )
                .refused
            };
            let across = refused(vec![calls_library("addon", "chemlib = '^1'")]);
            assert_eq!(across.len(), 1);
            let Refusal::Runtime(why) = &across[0].1 else {
                panic!("{across:?}")
            };
            assert!(
                why.starts_with(
                    "libaddon.so: imports env.chemlib_tanks, which no earlier member has. addon \
                     depends on chemlib, which is a native mod: if it was built calling that code"
                ),
                "{why}"
            );
            assert!(why.contains("#[mod_api::extension]"), "{why}");
            // Without a native dependency, the link error is as it was.
            let plain = refused(vec![calls_library("alone", "")]);
            assert_eq!(
                plain[0].1,
                Refusal::Runtime(
                    "libalone.so: imports env.chemlib_tanks, which no earlier member has".into()
                )
            );
            // Nor for an import of another namespace than functions', which no library has.
            let wasi = refused(vec![importing(
                "addon",
                "chemlib = '^1'",
                "wasi_snapshot_preview1",
                "fd_write",
            )]);
            assert_eq!(
                wasi[0].1,
                Refusal::Runtime(
                    "libaddon.so: imports wasi_snapshot_preview1.fd_write, which no earlier member has"
                        .into()
                )
            );
        });
    }
}

#[cfg(test)]
mod mixed_install_tests {
    use super::*;
    #[test]
    fn malformed_layout_retains_identity() {
        let why = refusal("malformed");
        assert!(why.contains("layouts.json is malformed"), "{why}");
    }
    fn refusal(hash: &str) -> String {
        let refused = refusals(hash);
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].0, "addon");
        refused[0].1.to_string()
    }
    /// The addon's refusals when it, a wasm mod, depends on the native `lib` this game runs.
    fn refusals(hash: &str) -> Vec<(String, Refusal)> {
        let root = tempfile::tempdir().unwrap().keep();
        let addon = root.join("addon");
        let library = root.join("lib");
        std::fs::create_dir_all(&addon).unwrap();
        std::fs::create_dir_all(library.join("src")).unwrap();
        let header = |id| {
            format!("id='{id}'\nname='{id}'\nversion='1'\napi='0.2'\ncapabilities=['registries']\n")
        };
        let module = b"\x00\x61\x73\x6d\x01\x00\x00\x00\x00\x0f\x08\x64\x79\x6c\x69\x6e\x6b\x2e\x30\x01\x04\x00\x00\x00\x00\x01\x04\x01\x60\x00\x00\x03\x02\x01\x00\x07\x2e\x03\x0e\x68\x6f\x72\x69\x7a\x6f\x6e\x5f\x6c\x61\x79\x6f\x75\x74\x00\x00\x0a\x68\x6f\x72\x69\x7a\x6f\x6e\x5f\x69\x6e\x00\x00\x0c\x68\x6f\x72\x69\x7a\x6f\x6e\x5f\x68\x6f\x6f\x6b\x00\x00\x0a\x04\x01\x02\x00\x0b";
        std::fs::write(addon.join("mod.wasm"), module).unwrap();
        std::fs::write(
            addon.join("horizon-mod.toml"),
            format!(
                "{}[dependencies]\nlib='*'\n[wasm]\nsha512='{}'\ntoolchain='t'\nbuilt_with='t'\n",
                header("addon"),
                horizon_mod_package::manifest::sha512_of(module)
            ),
        )
        .unwrap();
        std::fs::write(
            library.join("horizon-mod.toml"),
            format!(
                "{}[native]\ngame='26.3'\nhorizon='{}'\nmixins='{}'\n",
                header("lib"),
                "a".repeat(40),
                "b".repeat(40)
            ),
        )
        .unwrap();
        std::fs::write(
            library.join("Cargo.toml"),
            "[package]\nname='lib'\nversion='1.0.0'\n",
        )
        .unwrap();
        std::fs::write(library.join("src/lib.rs"), "pub fn run() {}\n").unwrap();
        std::fs::write(
            addon.join("layouts.json"),
            br#"{"lib":{"T":"0123456789abcdef"}}"#,
        )
        .unwrap();
        std::fs::write(
            library.join("layouts.json"),
            format!(r#"{{"lib":{{"T":"{hash}"}}}}"#),
        )
        .unwrap();
        if hash == "malformed" {
            std::fs::write(addon.join("layouts.json"), b"{").unwrap();
            std::fs::write(library.join("layouts.json"), b"{}").unwrap();
        }
        let launch = horizon_mod_package::selection::LaunchArguments::parse(
            [
                "--dev-mod".to_owned(),
                addon.to_str().unwrap().to_owned(),
                "--dev-mod".to_owned(),
                library.to_str().unwrap().to_owned(),
            ]
            .into_iter(),
            &root,
            &root,
            None,
        )
        .unwrap();
        let lib =
            Manifest::parse(&std::fs::read_to_string(library.join("horizon-mod.toml")).unwrap())
                .unwrap();
        let (loaded, _) = load_installed(&launch, &root, &[&lib], &[], &[]);
        std::fs::remove_dir_all(root).unwrap();
        assert!(loaded.members.is_empty());
        loaded.refused
    }
    #[test]
    fn wasm_to_native_layout_mismatch_names_the_type() {
        assert_eq!(
            refusal("1123456789abcdef"),
            "addon: layout mismatch in library lib for type T"
        );
    }
    #[test]
    fn wasm_to_native_matching_layout_passes_the_package_checks() {
        // The test module is no real mod, so it stops later (no std member beside the test
        // binary, or no boundary exports), but not on its dependency across targets.
        let refused = refusals("0123456789abcdef");
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].0, "addon");
        assert!(
            !matches!(
                refused[0].1,
                Refusal::Package(_) | Refusal::MissingDependency { .. }
            ),
            "{:?}",
            refused[0].1
        );
    }
}

/// Resolve generated boundary operations for hand-written guest integration fixtures.
#[cfg(feature = "listener-fixture")]
pub fn fixture_import_id(owner: &str, method: &str) -> Option<u32> {
    boundary::import_id(owner, method)
}
/// Resolve generated hook operations for hand-written guest integration fixtures.
#[cfg(feature = "listener-fixture")]
pub fn fixture_export_id(owner: &str, method: &str) -> Option<u32> {
    boundary::export_id(owner, method)
}

/// The private compiler cache key under the production engine configuration, for executable
/// smoke tests of the hidden compiler entry.
#[cfg(feature = "runtime-fixture")]
pub fn compile_child_key(bytes: &[u8]) -> Result<String, String> {
    let engine = runtime::engine().map_err(|error| error.to_string())?;
    Ok(module_cache::ModuleCache::key(&engine, bytes))
}
