//! The WebAssembly interface of the mod API: every method of the traits a mod calls (the hosts,
//! the backends, the drawing contexts) and every method it implements (`Hooks`, the parts, the
//! capability handlers), through one shared-memory boundary and the glue on both sides of it.
mod append;
mod borrowed;
mod calls;
mod codecs;
mod host;
mod names;
mod older_events;
pub use names::no_wider_than;
mod prepared;
#[cfg(test)]
mod prepared_tests;
pub use host::{generate_coverage, generate_host};
mod trait_roles;
mod ty;
mod wrappers;

use crate::capability_providers::key_shapes;
use crate::index::{Found, Index};
use std::fmt::Write as _;
use std::path::Path;
use syn::{FnArg, Item, Pat, ReturnType, TraitItem};
use ty::{Ty, Types};

/// Traits a mod calls: their methods are the world's imports.
pub(super) const IMPORTS: &[&str] = &[
    "Host",
    "ServerHost",
    "ClientHost",
    "Backend",
    "BackendMut",
    "ClientBackendMut",
    "DrawContext",
    "BlockEntityDrawContext",
    "WorldDrawContext",
    "CameraDrawContext",
    "LevelHost",
    "LevelRandomHost",
    "LevelTicksHost",
    "LevelWriteHost",
    "ConfigFiles",
    "Commands",
    "Levels",
    "Messages",
    "Players",
    "Profiles",
    "RuntimeLevels",
    "ClientSession",
    "RenderAssets",
    "InstanceGroups",
    "Tags",
    "item::menu::SlotView",
    "Registrar",
    "CapabilityProviders",
    "TicketValidation",
    "DataLoadContext",
    "LoopContext",
    "LivingEntityView",
    "WorldgenHost",
    "GenerationContext",
    "PieceContext",
    "StructureRandom",
    "AttachmentStore",
    "ServerReloadListeners",
    "GameTests",
    "ClientReloadListeners",
    "PackFinders",
    "ColorResolvers",
    "BlockTintSources",
    "CauldronInteractions",
    "SectionGeometryRenderers",
    "SectionGeometryContext",
    "SkinProcessors",
    "ParticleProviders",
    "EnchantmentDamageEffects",
    "PoiTypeExtensions",
    "VillagerProfessions",
    "VillagerTypes",
    "LoadConditions",
    "CauldronFluidContents",
    "BlockAndTintGetter",
    "GroundLevel",
    "BlockMetadata",
    "ServerReloadResources",
    "CriterionContext",
    "UnspawnedMobEdits",
];

/// Imported traits some calls hand over (a loot event lends its tags) and every other call
/// reaches through another's method: the lent one first, else `(accessor, expression on h)`.
pub(super) const LENT_OR_REACHED: &[(&str, &str, &str)] = &[
    ("Tags", "level_host", "h.tags()"),
    ("Tags", "host", "h.tags()"),
];

/// Imported traits a call never hands over, each reached through another's method instead.
pub(super) const REACHED: &[(&str, &str, &str)] = &[
    ("ConfigFiles", "", ""),
    ("Commands", "server_host_mut", "Ok(h.commands())"),
    ("Levels", "server_host", "Ok(h.levels())"),
    ("Messages", "server_host", "Ok(h.messages())"),
    ("Players", "server_host", "Ok(h.players())"),
    ("Profiles", "server_host_mut", "Ok(h.profiles())"),
    ("RuntimeLevels", "server_host_mut", "Ok(h.runtime_levels())"),
    ("ClientSession", "client_host", "Ok(h.client_session())"),
    ("RenderAssets", "client_host", "Ok(h.render_assets())"),
    ("InstanceGroups", "client_host", "Ok(h.instance_groups())"),
    // A level hook's host first: inside a level write it is the one the call hands over.
    (
        "AttachmentStore",
        "",
        "level_random_host_mut().map(|h| h.attachments()).or_else(|_| host_mut().map(|h| h.attachments()))",
    ),
    (
        "CapabilityProviders",
        "host",
        "Ok(h.capability_providers())",
    ),
    (
        "ServerReloadResources",
        "server_host",
        "Ok(h.reload_resources())",
    ),
    (
        "Backend",
        "host",
        "h.backend().map(crate::BackendRef::open).ok_or_else(|| missing(\"game backend\"))",
    ),
    (
        "BackendMut",
        "server_host_mut",
        "crate::backend_mut_of(h).ok_or_else(|| missing(\"game backend\"))",
    ),
    (
        "ClientBackendMut",
        "client_host_mut",
        "crate::client_backend_mut_of(h).ok_or_else(|| missing(\"client game backend\"))",
    ),
];

/// Bounded file-capability selectors, shared by the guest proxy and host dispatch.
pub(super) const FILE_ROOTS: &[(u8, &str, &str)] = &[
    (0, "Host", "config_files"),
    (1, "Host", "data_files"),
    (2, "ServerHost", "world_data_files"),
];

/// Traits a mod implements: their methods are the world's exports. The handler traits the
/// capability keys name join them (`exports`).
const EXPORTS: &[&str] = &[
    "Hooks",
    "ReloadApply",
    "BlockEntityTransform",
    "StructureType",
    "StructurePiece",
    "BlockPart",
    "BlockEntityPart",
    "ItemPart",
    "MenuPart",
    "FluidPart",
    "ServerReloadListener",
    "LoadCondition",
    "GameTestFunction",
    "ClientReloadListener",
    "BiomeColorResolver",
    "BlockTintSource",
    "Interaction",
    "SectionGeometry",
    "SkinProcessor",
    "ParticleProvider",
    "EnchantmentDamageEffect",
    "CommandArgumentType",
    "EntitySelectorType",
    "GroundStateProvider",
    "PlaceProvider",
    "TooltipAppender",
    "CriterionTest",
    // Registration sends the owner to the game, never back to another mod.
    "CraftingRecipeHandlerV2",
];

/// Every exported trait: [`EXPORTS`], then the handler traits `mod_api`'s capability keys name
/// (`ResourceHandler<ItemResource>`), each instance of a generic one its own export. Set once,
/// by `surface`.
pub(super) fn exports() -> &'static [&'static str] {
    trait_roles::exports()
}

/// All imported traits, including discovered per-item declarations.
pub(super) fn imports() -> &'static [&'static str] {
    trait_roles::imports()
}

/// Whether the game also hands a mod objects of exported trait `owner` (a capability's handler,
/// another mod's provider): the mod calls one through the `held-<interface>` imports, by the
/// index the game keeps it under.
pub(super) fn held(owner: &str) -> bool {
    owner == "PlaceProvider" || (exports().contains(&owner) && !EXPORTS.contains(&owner))
}

/// The contexts of the load phase: the catalog's registration and data-load contexts and a
/// resource reload's. A call given one reads and parses data, so it runs within the load limit
/// (`Budgets::load`), not a hook call's.
const LOAD_CONTEXTS: &[&str] = &[
    "RegistrationContext",
    "DataLoadContext",
    "ServerReloadContext",
    "ClientReloadContext",
];

/// The traits the game calls on its worker threads: a mod's structure types and their pieces on
/// the worldgen workers, its block tint sources, colour resolvers and section geometry on the
/// meshing workers, its skin processors on the skin download workers. They keep no mutable state and get
/// no `Host`.
const WORKERS: &[&str] = &[
    "BlockEntityTransform",
    "PoolElementType",
    "StructureType",
    "StructurePiece",
    "BlockTintSource",
    "BiomeColorResolver",
    "SectionGeometry",
    "SkinProcessor",
];

/// What a call of `method` is to the runtime, for its limits and its wait. A method given the
/// worldgen context (`alter_ground`, a worldgen Part method) runs on the worldgen workers too.
/// Registry readers decode the whole table at registration seal, without a Host or context.
pub(super) fn call_class(types: &ty::Types<'_>, method: &Method) -> &'static str {
    if WORKERS.contains(&method.owner) || takes(types, method, &["WorldgenHost"]) {
        "super::Call::Worker"
    } else if method.owner == "ModRegistrySink" || takes(types, method, LOAD_CONTEXTS) {
        "super::Call::Load"
    } else {
        "super::Call::Hook"
    }
}

/// Whether one of `method`'s arguments is one of `contexts`.
fn takes(types: &ty::Types<'_>, method: &Method, contexts: &[&str]) -> bool {
    method.params.iter().any(|(_, ty)| {
        let ty = match ty {
            ty::Ty::Ref(inner, _) => &**inner,
            ty => ty,
        };
        match ty {
            ty::Ty::Dyn(name, _) => contexts.contains(&name.as_str()),
            ty::Ty::Named(def) => contexts
                .iter()
                .any(|name| types.defs[*def].rust.rsplit("::").next() == Some(*name)),
            _ => false,
        }
    })
}

/// A trait object that crosses without methods: a provider of a mod's own handler type,
/// erased (`Arc<dyn Any + Send + Sync>`), which only mods of its group take back.
pub(super) const ERASED: &str = "Any";

/// An owner as written (`ResourceHandler<ItemResource>`): the trait's path, and its type arguments.
fn owner_parts(owner: &str) -> Result<(Vec<String>, Vec<syn::Type>), String> {
    let path: syn::Path = syn::parse_str(owner).map_err(|e| format!("{owner}: {e}"))?;
    let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    let args = match &path.segments.last().unwrap().arguments {
        syn::PathArguments::AngleBracketed(args) => args
            .args
            .iter()
            .filter_map(|arg| match arg {
                syn::GenericArgument::Type(ty) => Some(ty.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    Ok((segments, args))
}

/// The exported traits the mod itself answers, with no handler index, and the guest's
/// expression for its implementation of each; every other export is a registered handler's.
pub(super) const MOD_EXPORTS: &[(&str, &str)] = &[("Hooks", "super::hooks()")];

/// The guest's receiver of `owner`'s exports, if the mod itself answers them.
pub(super) fn mod_receiver(owner: &str) -> Option<&'static str> {
    MOD_EXPORTS
        .iter()
        .find(|(o, _)| *o == owner)
        .map(|(_, r)| *r)
}

pub(super) use mod_surface::boundary::SUBSCRIBED;

/// One trait method as it crosses.
#[derive(Debug)]
pub(super) struct Method {
    /// The interface the method belongs to: the union trait a host's area traits are parts of.
    pub(super) owner: &'static str,
    /// The area trait that declares it, when it is a part of `owner` (`host::items::ItemsHost`).
    pub(super) via: Option<String>,
    pub(super) name: String,
    /// The hook name a published SDK had it under, where that is another.
    pub(super) wire: Option<String>,
    pub(super) access: Option<String>,
    /// `Some(mutable)` for a `self` receiver.
    pub(super) receiver: Option<bool>,
    pub(super) params: Vec<(String, Ty)>,
    pub(super) ret: Ty,
}

/// A method that can't cross, and why.
#[derive(Debug)]
pub(super) struct Unbound {
    pub(super) owner: &'static str,
    pub(super) name: String,
    pub(super) why: String,
}

pub(super) struct Surface<'a> {
    /// The methods that mention a type that does not cross: the traits still need them, and
    /// each answers that it is not available.
    pub(super) dropped: Vec<Method>,
    /// The variants of the generated `HookId`, each with its hook's name on the wire.
    pub(super) hooks: Vec<(String, String)>,
    pub(super) types: Types<'a>,
    pub(super) methods: Vec<Method>,
    pub(super) unbound: Vec<Unbound>,
    /// The methods whose doc says `Not on wasm: <why>.`
    pub(super) excused: Vec<(&'static str, String)>,
    /// Each imported trait with the area traits that are parts of it.
    pub(super) parts: Vec<(&'static str, String)>,
}

/// The calls that cross with a type as a published SDK had it, though the API's own has another
/// shape: the type, and the call itself is served by `mod_api::wire::published::<owner>_<method>`.
/// The type names its published form as its `#[wire(via)]`, so both sides hash the call as that
/// SDK did.
pub(super) const PUBLISHED_FORMS: &[(&str, &str, &str)] = &[
    ("CapabilityProviders", "block_container", "ModContainer"),
    ("CapabilityProviders", "block_energy", "ModEnergyBuffer"),
    ("Registrar", "block_container", "ModContainer"),
    ("Registrar", "block_energy", "ModEnergyBuffer"),
    ("Registrar", "menu_recipe_book", "Screen"),
];

/// The calls a wasm mod is denied, with the reply the host gives a binary that still imports
/// one. Their trait methods are `#[cfg(not(target_arch = "wasm32"))]`, so the wasm guest has no
/// impl of them, and a mod that calls one fails to compile for wasm; the import names stay in the
/// table so the runtime can refuse a binary built before (#20072).
pub(super) const WASM_DENIED: &[(&str, &str, &str)] = &[
    ("ClientHost", "clipboard_text", "None::<String>"),
    ("ClientHost", "set_clipboard_text", "false"),
];

/// Calls the boundary cannot carry whose wasm guest keeps a method that traps, with why.
/// Not `Not on wasm:`, which drops the method from the guest: published mods would no longer
/// build, and every later call would be renumbered.
pub(super) const TRAPS_ON_WASM: &[(&str, &str, &str)] = &[(
    "ServerHost",
    "enchantment_level_for",
    "edits the borrowed `ItemEnchantments` in place",
)];

/// The line on a method's doc that keeps it off wasm, and says why.
const NOT_ON_WASM: &str = "Not on wasm: ";

/// Whether `attrs`' doc has a [`NOT_ON_WASM`] line with a reason.
fn not_on_wasm(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| match &attr.meta {
        syn::Meta::NameValue(doc) if doc.path.is_ident("doc") => match &doc.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(line),
                ..
            }) => line
                .value()
                .trim()
                .strip_prefix(NOT_ON_WASM)
                .is_some_and(|why| why.len() > 1),
            _ => false,
        },
        _ => false,
    })
}

/// The methods of the bound traits, with their types resolved. `hooks` and `host` are the
/// generated sources `mod_api` includes.
#[cfg(test)]
pub(super) fn surface<'a>(
    root: &'a Path,
    included: &'a [(&'a str, &'a str)],
) -> Result<Surface<'a>, String> {
    surface_with_index(root, Index::new(root, included), None, None)
}

/// Half-open private record ranges first allocated while resolving exported hook methods.
pub(super) type NativeHookRecords = std::collections::BTreeMap<String, Vec<(usize, usize)>>;

/// Resolves the bound traits' methods from an existing [`Index`]. With `missing`, a listed
/// boundary trait the tree does not have is pushed there instead of refusing the tree (the
/// surface export reads older trees whose API predates a listed trait; the build never does).
pub(super) fn surface_with_index<'a>(
    root: &'a Path,
    index: Index<'a>,
    mut missing: Option<&mut Vec<String>>,
    mut native_records: Option<&mut NativeHookRecords>,
) -> Result<Surface<'a>, String> {
    let mut types = Types::new(index)?;
    let api = types.index.module("mod_api", &[])?;
    let (imported, mut exported, paths) = trait_roles::declared(root)?;
    types.index.read.borrow_mut().extend(paths);
    for shape in key_shapes(&mut types.index)? {
        for owner in [shape.handler.clone(), shape.provider()] {
            if !exported.contains(&owner) {
                exported.push(owner);
            }
        }
    }
    trait_roles::select(imported, exported);
    let mut methods = Vec::new();
    let mut unbound = Vec::new();
    let mut excused = Vec::new();
    let mut parts = Vec::new();
    let mut hooks = hook_ids(&mut types)?;
    let renamed: std::collections::HashMap<String, String> = (crate::Catalog::load(root)?.hooks)
        .into_iter()
        .filter_map(|hook| Some((hook.name, hook.wire?)))
        .collect();
    for owner in imports().iter().chain(exports()) {
        let (path, args) = owner_parts(owner)?;
        let id = match (types.index.resolve_path(api, &path), missing.as_deref_mut()) {
            (Ok(Found::Item(id)), _) => id,
            (_, Some(missing)) => {
                missing.push((*owner).to_owned());
                continue;
            }
            (Err(error), None) => return Err(error),
            (Ok(_), None) => return Err(format!("{owner} is not a mod_api trait")),
        };
        let Item::Trait(item) = types.index.item(id).clone() else {
            return Err(format!("{owner} is not a trait"));
        };
        // A generic trait's instance: its parameters as the owner's arguments.
        let mut subst = Vec::new();
        for (param, arg) in item.generics.type_params().zip(&args) {
            subst.push((param.ident.to_string(), types.ty(api, arg, &[])?));
        }
        // The trait's own methods, then those of the area traits it is a union of.
        let mut members: Vec<(usize, Option<String>, syn::TraitItemFn)> = Vec::new();
        for item in &item.items {
            if let TraitItem::Fn(function) = item {
                members.push((id.module, None, function.clone()));
            }
        }
        for bound in &item.supertraits {
            let syn::TypeParamBound::Trait(bound) = bound else {
                continue;
            };
            let segments: Vec<String> = bound
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect();
            let area_union = (segments.len() == 4 && segments[..2] == ["crate", "host"])
                || (segments.len() == 3 && segments[..2] == ["crate", "parts"]);
            if !area_union {
                continue;
            }
            let via = segments[1..].join("::");
            let Found::Item(part) = types.index.resolve_path(api, &segments[1..])? else {
                return Err(format!("{via} is not a mod_api trait"));
            };
            let Item::Trait(part_item) = types.index.item(part).clone() else {
                return Err(format!("{via} is not a trait"));
            };
            parts.push((*owner, via.clone()));
            for item in part_item.items {
                if let TraitItem::Fn(function) = item {
                    members.push((part.module, Some(via.clone()), function));
                }
            }
        }
        for (module, via, function) in &members {
            let name = function.sig.ident.to_string();
            let subscription = SUBSCRIBED.iter().any(|(o, n)| o == owner && *n == name);
            // A hidden game call crosses too: the API's own functions make it
            // (`RegistryEntry::as_block_key`).
            let game_call = function.attrs.iter().any(|a| a.path().is_ident("access"));
            if (hidden(&function.attrs) && !subscription && !game_call)
                || computed_in_mod(owner, &name)
            {
                continue;
            }
            let native_only = not_on_wasm(&function.attrs);
            if native_only {
                excused.push((*owner, name.clone()));
            }
            let record_hook = native_records.is_some()
                && exports().contains(owner)
                && hooks.iter().any(|(_, hook_name)| hook_name == &name);
            let first_record = types.defs.len();
            match method(&mut types, *module, owner, function, &subst) {
                Ok(mut method) => {
                    method.via = via.clone();
                    if exports().contains(owner) {
                        method.wire = renamed.get(&method.name).cloned();
                    }
                    methods.push(method);
                }
                Err(why) => unbound.push(Unbound { owner, name, why }),
            }
            if let Some(records) = native_records.as_deref_mut()
                && record_hook
            {
                records
                    .entry(function.sig.ident.to_string())
                    .or_default()
                    .push((first_record, types.defs.len()));
            }
        }
    }
    // A method the API keeps off wasm (`Not on wasm:`) is gated out of the trait on that target:
    // no table holds it, and a native build of the guest answers that it is unavailable.
    // Keep LevelHost::tags with the local frame proxies even though wasm can now
    // use it. It has no import and must not shift the IDs of later imports.
    let (dropped, methods): (Vec<Method>, Vec<Method>) = methods.into_iter().partition(|m| {
        excused.iter().any(|(o, n)| *o == m.owner && *n == m.name)
            || (m.owner == "LevelHost" && m.name == "tags" && frame_accessor(m))
    });
    for (_, name) in &mut hooks {
        if let Some(wire) = renamed.get(name) {
            name.clone_from(wire);
        }
    }
    let target = root.join("target");
    std::fs::create_dir_all(&target).map_err(|e| format!("creating wire report directory: {e}"))?;
    // Track the source of checked codecs as a build-script dependency. Module
    // lookup loads it into Index even though call generation never parses its fields.
    types
        .index
        .module("mod_api", &["wire".into(), "wire_types".into()])?;
    for owner in exports() {
        let (path, _) = owner_parts(owner)?;
        // Missing only where `missing` let the first pass skip it.
        let Ok(Found::Item(id)) = types.index.resolve_path(api, &path) else {
            continue;
        };
        let Item::Trait(item) = types.index.item(id) else {
            continue;
        };
        let mut list = vec![owner.to_string()];
        for bound in &item.supertraits {
            if let syn::TypeParamBound::Trait(t) = bound {
                let name = t.path.segments.last().unwrap().ident.to_string();
                if exports().contains(&name.as_str()) {
                    list.push(name);
                }
            }
        }
        types.views.push((owner.to_string(), list));
    }
    Ok(Surface {
        dropped,
        hooks,
        types,
        methods,
        unbound,
        excused,
        parts,
    })
}

/// A frame resource already reborrowed through `REACHED`: acquiring it on the
/// guest needs no wire call. Its trait methods are the actual imports.
pub(super) fn frame_accessor(method: &Method) -> bool {
    method.params.is_empty()
        && imports().contains(&method.owner)
        && matches!(&method.ret, Ty::Dyn(name, _) if imports().iter().any(|owner| owner.rsplit("::").next() == Some(name.as_str())))
}

/// A fallible borrowed frame getter sends only its availability result across
/// Wire. The actual borrowed host remains in the synchronous native call frame.
pub(super) fn fallible_frame_accessor(method: &Method) -> Option<(&str, bool, &Ty)> {
    if !method.params.is_empty() || !imports().contains(&method.owner) {
        return None;
    }
    let Ty::Result(ok, error) = &method.ret else {
        return None;
    };
    let Ty::Dyn(name, mutable) = &**ok else {
        return None;
    };
    imports()
        .iter()
        .any(|owner| owner.rsplit("::").next() == Some(name.as_str()))
        .then_some((name.as_str(), *mutable, &**error))
}

/// The coverage check: every method of the bound traits crosses to wasm, or its doc says why
/// not (`/// Not on wasm: <why>.`), and no method that crosses says it doesn't. The game's and
/// the mods' builds both run it, so the wasm side can't fall behind the API.
fn coverage(surface: &Surface<'_>) -> Result<(), String> {
    let excused = |owner: &str, name: &str| {
        surface
            .excused
            .iter()
            .any(|(o, n)| *o == owner && n == name)
    };
    let mut problems: Vec<String> = surface
        .unbound
        .iter()
        .filter(|u| !excused(u.owner, &u.name))
        .map(|u| {
            format!(
                "{}::{} doesn't cross to wasm ({}): fix its types, or add `/// {NOT_ON_WASM}<why>.` to its doc",
                u.owner, u.name, u.why
            )
        })
        .collect();
    problems.extend(
        surface
            .methods
            .iter()
            .filter(|m| excused(m.owner, &m.name) && !frame_accessor(m))
            .map(|m| {
                format!(
                    "{}::{} crosses to wasm: remove `{NOT_ON_WASM}` from its doc",
                    m.owner, m.name
                )
            }),
    );
    match problems.is_empty() {
        true => Ok(()),
        false => Err(problems.join("\n")),
    }
}

/// The variants of the generated `HookId`, each with its hook's name.
fn hook_ids(types: &mut Types<'_>) -> Result<Vec<(String, String)>, String> {
    let api = types.index.module("mod_api", &[])?;
    let Found::Item(id) = types.index.resolve_path(api, &["HookId".to_string()])? else {
        return Err("HookId is not a mod_api enum".into());
    };
    let Item::Enum(item) = types.index.item(id) else {
        return Err("HookId is not an enum".into());
    };
    Ok(item
        .variants
        .iter()
        .map(|v| {
            (
                v.ident.to_string(),
                heck::ToSnakeCase::to_snake_case(v.ident.to_string().as_str()),
            )
        })
        .collect())
}

fn method(
    types: &mut Types<'_>,
    module: usize,
    owner: &'static str,
    function: &syn::TraitItemFn,
    subst: &[(String, Ty)],
) -> Result<Method, String> {
    let sig = &function.sig;
    if sig.generics.type_params().next().is_some() {
        return Err("generic".into());
    }
    let mut receiver = None;
    let mut params = Vec::new();
    for input in &sig.inputs {
        match input {
            FnArg::Receiver(r) => receiver = Some(r.mutability.is_some()),
            FnArg::Typed(arg) => {
                let name = match &*arg.pat {
                    Pat::Ident(ident) => ident.ident.to_string(),
                    _ => format!("arg{}", params.len()),
                };
                let name = name.trim_start_matches('_').to_string();
                params.push((name, types.ty(module, &arg.ty, subst)?));
            }
        }
    }
    let ret = match &sig.output {
        ReturnType::Default => Ty::Unit,
        ReturnType::Type(_, ty) => types.ty(module, ty, subst)?,
    };
    Ok(Method {
        owner,
        via: None,
        name: sig.ident.to_string(),
        wire: None,
        access: function
            .attrs
            .iter()
            .find(|a| a.path().is_ident("access"))
            .map(|a| a.parse_args::<syn::Ident>().map(|i| i.to_string()))
            .transpose()
            .map_err(|e| e.to_string())?,
        receiver,
        params,
        ret,
    })
}

/// Methods the guest proxy computes locally from its own trait impls (no wire call of their own;
/// their returned handle's methods cross through the backend imports).
fn computed_in_mod(owner: &str, name: &str) -> bool {
    matches!((owner, name), ("LevelHost", "block_states"))
}

fn hidden(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        matches!(&attr.meta, syn::Meta::List(list)
            if list.path.is_ident("doc") && list.tokens.to_string() == "hidden")
    })
}

/// What the boundary generates from the API's sources and its generated files: the `Wire`
/// impls and layout hash of `mod_api`, and the mod's side of every call.
pub struct Generated {
    pub wire: String,
    pub guest: String,
    /// Every source file read to derive them, for the build script to track.
    pub sources: Vec<std::path::PathBuf>,
}

pub fn generate(root: &Path, included: &[(&str, &str)]) -> Result<Generated, String> {
    let mut index = Index::new(root, included);
    let providers = crate::capability_providers::generate_from_index(&mut index)?;
    generate_with_index(root, index, providers, None)
}

pub(super) fn generate_with_index<'a>(
    root: &'a Path,
    mut index: Index<'a>,
    providers: impl Into<std::borrow::Cow<'a, str>>,
    native_records: Option<&mut NativeHookRecords>,
) -> Result<Generated, String> {
    index.add_included("capability_providers_generated.rs", providers);
    let surface = surface_with_index(root, index, None, native_records)?;
    coverage(&surface)?;
    names::check_names(&surface.methods)?;
    let mut wire = borrowed::calls(&surface.types);
    let mut guest = calls::guest(
        &surface.types,
        &surface.methods,
        &surface.dropped,
        &surface.excused,
        &surface.parts,
    );
    guest.push_str(&calls::hook_names(&surface.hooks));
    let prepared = crate::Catalog::load(root)?
        .hooks
        .into_iter()
        .filter_map(|hook| hook.prepared.map(|field| (hook.name, field)))
        .collect::<Vec<_>>();
    guest.push_str(&calls::dispatch(&surface.types, &surface.methods, &prepared).0);
    let abis = prepared::describe(&surface.methods, &prepared)?;
    let codecs = codecs::Codecs::read(root, &surface.types.index)?;
    // The transport's own payloads, by the aliases both sides use: no call's signature names
    // them. `HOST_RELEASE` takes one `Id`; `HOST_LOG`'s text and a refusal's reason are a
    // `String`, `HOST_LOG` leading with its level byte.
    let control = [
        "crate::wire::InitInput",
        "crate::wire::ReleaseInput",
        "crate::wire::Id",
        "String",
        "crate::wire::CallsAnswer",
    ]
    .iter()
    .map(|ty| format!("hash = crate::wire::layout_mix(hash, <{ty} as crate::wire::Wire>::layout(&mut vec![]));"))
    .collect::<String>();
    let _ = writeln!(
        wire,
        "/// What every mod of a group and the game must agree on exactly; each call is checked on\n/// its own (`call_layouts`).\n#[doc(hidden)]\npub fn wire_core_layout() -> u64 {{ wire_core_layout_with(crate::wire::PROTOCOL) }}\n/// [`wire_core_layout`] with `protocol` for the transport's values.\n#[doc(hidden)]\npub fn wire_core_layout_with(protocol: &[(&str, u64)]) -> u64 {{ let mut hash = {:#x}; {control} for &(name, value) in protocol {{ hash = crate::wire::layout_mix(crate::wire::layout_mix(hash, crate::wire::layout_name(name)), value); }} hash }}\nconst _: () = assert!(crate::wire::PREPARE == {:#x} && crate::wire::RELEASE_PREPARED == {:#x}, \"the generator's prepared ids are the transport's\");",
        core(codecs.shared(&core_owned(&abis).join(" ")), FILE_ROOTS),
        prepared::PREPARE,
        prepared::RELEASE,
    );
    wire.push_str(&names::layouts(
        &surface.types,
        &surface.methods,
        &surface.dropped,
        &codecs,
    ));
    writeln!(
        wire,
        "#[doc(hidden)] pub fn prepared_abi_layout() -> u64 {{ {} }}",
        prepared::layout_code(&abis)
    )
    .unwrap();
    let complete = if abis.is_empty() {
        "wire_core_layout()"
    } else {
        "crate::wire::layout_mix(wire_core_layout(),prepared_abi_layout())"
    };
    writeln!(wire, "#[doc(hidden)] pub static WIRE_LAYOUT: ::std::sync::LazyLock<u64> = ::std::sync::LazyLock::new(|| {{ {complete} }});").unwrap();
    let mut sources = surface.types.index.read.take();
    sources.extend(codecs.sources);
    Ok(Generated {
        wire,
        guest,
        sources,
    })
}

/// The owned types the transport's control payloads reach, which no call names: `InitInput`, what
/// a mod's start receives, is a list of `PackageInfo`. The core hash mixes in their layouts.
const CONTROL_OWNED: &[&str] = &["mod_api::PackageInfo"];

/// The owned types the core reaches, by the path the glue names them by: the control payloads'
/// and those of the prepared hooks' entries (`reads:Vec<crate::EquipReadRow>`), sorted.
fn core_owned(abis: &[prepared::Abi]) -> Vec<String> {
    let mut paths: std::collections::BTreeSet<String> = CONTROL_OWNED
        .iter()
        .map(|path| (*path).to_owned())
        .collect();
    for entry in abis.iter().flat_map(|abi| &abi.entries) {
        for argument in entry.input.iter().chain(&entry.output) {
            let ty = argument.split_once(':').map_or(*argument, |(_, ty)| ty);
            let ty = ty
                .strip_prefix("Vec<")
                .and_then(|ty| ty.strip_suffix('>'))
                .unwrap_or(ty);
            // `crate::wire::Id` is a transport value; scalars and tuples have no owned type.
            if let Some(name) = ty.strip_prefix("crate::")
                && !name.starts_with("wire::")
            {
                paths.insert(format!("mod_api::{name}"));
            }
        }
    }
    paths.into_iter().collect()
}

/// What a wasm mod and the game check each other by when it loads (`mod_surface::boundary`):
/// every call's key, signature hash and the owned types and codecs it reaches, as `call_layouts`
/// mixes them, a fingerprint of the core hash's inputs that the source holds (the shared codecs and
/// the transport values, and the prepared hooks' ABI) and the owned types the
/// core reaches: the control payloads' and the prepared hooks' entries' (`prepared_abi_layout`
/// mixes in each entry type's layout). The owned types' shapes are left for the surface export
/// to fill in.
pub(crate) fn boundary(
    root: &Path,
    surface: &Surface<'_>,
) -> Result<mod_surface::boundary::Boundary, String> {
    let prepared = crate::Catalog::load(root)?
        .hooks
        .into_iter()
        .filter_map(|hook| hook.prepared.map(|field| (hook.name, field)))
        .collect::<Vec<_>>();
    let abis = prepared::describe(&surface.methods, &prepared)?;
    let codecs = codecs::Codecs::read(root, &surface.types.index)?;
    let core = names::fnv(&format!(
        "{:#x};{:#x};{:#x};{}",
        core(codecs.shared(&core_owned(&abis).join(" ")), FILE_ROOTS),
        prepared::PREPARE,
        prepared::RELEASE,
        prepared::layout_code(&abis)
    ));
    let calls = names::calls(&surface.types, &surface.methods, &surface.dropped, &codecs)
        .into_iter()
        .map(|call| mod_surface::boundary::Call {
            key: call.key,
            signature: format!("{:016x}", call.signature),
            narrower: (call.narrower.iter())
                .map(|was| format!("{was:016x}"))
                .collect(),
            codecs: (call.codecs != 0).then(|| format!("{:016x}", call.codecs)),
            export: call.export,
            owned: call
                .owned
                .iter()
                .map(|def| mod_surface::boundary::Owned {
                    path: surface.types.defs[*def].rust.clone(),
                    shape: None,
                    older: vec![],
                })
                .collect(),
        })
        .collect();
    Ok(mod_surface::boundary::Boundary {
        schema: mod_surface::boundary::SCHEMA,
        core: format!("{core:016x}"),
        core_owned: core_owned(&abis)
            .into_iter()
            .map(|path| mod_surface::boundary::Owned {
                path,
                shape: None,
                older: vec![],
            })
            .collect(),
        calls,
        wrappers: (wrappers::read(root, &surface.methods)?.into_iter())
            .map(|(item, calls)| (item, calls.into_iter().collect()))
            .collect(),
        loads: Some(mod_surface::boundary::Loads::here()),
        revision: revision(root)?,
    })
}

/// `mod_api::wire::REVISION` in the API at `root`; `None` before it had one.
fn revision(root: &Path) -> Result<Option<u32>, String> {
    let path = root.join("crates/horizon-mod-vocab/src/wire/mod.rs");
    match std::fs::read_to_string(&path) {
        Ok(source) => read_revision(&source).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// The wire revision a source declares. One that is there in a form this cannot read is an error:
/// taken as absent, a type could grow without a new revision.
fn read_revision(source: &str) -> Result<Option<u32>, String> {
    let file = syn::parse_file(source).map_err(|e| e.to_string())?;
    let mut found = file.items.iter().filter_map(|item| match item {
        Item::Const(item) if item.ident == "REVISION" => Some(&*item.expr),
        _ => None,
    });
    match (found.next(), found.next()) {
        (Some(syn::Expr::Lit(value)), None) => match &value.lit {
            syn::Lit::Int(number) => number.base10_parse().map(Some).map_err(|e| e.to_string()),
            _ => Err("REVISION is no whole number".to_string()),
        },
        (None, _) if !names_revision(source.parse().map_err(|e| format!("{e}"))?) => Ok(None),
        _ => Err("REVISION has to be one constant with a plain number".to_string()),
    }
}

/// Whether `REVISION` occurs in the code, which leaves comments out.
fn names_revision(code: proc_macro2::TokenStream) -> bool {
    code.into_iter().any(|token| match token {
        proc_macro2::TokenTree::Ident(name) => name == "REVISION",
        proc_macro2::TokenTree::Group(group) => names_revision(group.stream()),
        _ => false,
    })
}

/// The seed of the core hash: the transport's rules no call's signature carries, and the
/// hand-written codecs every call shares (`codecs`), whose bytes no declared layout describes.
/// The calls
/// themselves are checked one by one (`names`), so an added call leaves it as it was.
fn core(codecs: u64, file_roots: &[(u8, &str, &str)]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut feed = |text: &str| {
        for byte in text.bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    // A new value here refuses every mod built before it, those of the positional ABI first.
    feed(
        "calls by name (#18253): imports horizon.<owner>::<name>#<signature>, horizon.host for the reserved ids only; exports by name-hash id; CALLS answers call_layouts",
    );
    // Resource-control values are part of the interface even though they do not
    // appear in a catalog signature. Older guests may have allocated identity zero.
    feed(
        "resource generation zero reserved; Any identity zero is Unsupported/cross-group capability",
    );
    // The reserved ids and the group state's words are mixed in at run time from the
    // constants the transport uses (`crate::wire::PROTOCOL`), not described here.
    // Behaviour, not a value: what a member's allocator does with the group's budget.
    feed("members allocate through an evicting global allocator");
    // The selector table the generated guest proxy and host dispatch are both written from.
    feed(&format!("file roots {file_roots:?}"));
    feed(&format!("hand-written codecs {codecs:#x}"));
    hash
}

#[cfg(test)]
mod tests;
