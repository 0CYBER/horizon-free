// game-module-visibility: pub(crate)
//! Mods in the game (`docs/modding/src/how-to/content-mods.md`): content mods' blocks, items, data and
//! assets (`content_root`), and the Mods page's rows. Code mods are native (`native_hooks.rs`)
//! or wasm (`horizon-mod-wasm`, loaded at startup); any other executable file is refused.
use super::{Game, execution_role::ExecutionRole, registration_capability_coverage as coverage};
mod menu_books;
mod standalone;
use horizon_client::{
    lang,
    mod_list::{self, Installed},
};
use horizon_mod_package::manifest::{MissingJar, jar_requirements_for, missing_jars};
use horizon_world::{
    item_defaults::ItemData,
    native_load_context::{LoadContext, LoadInputs},
};
use mod_api::__private::game::*;
use mod_api::RegistrationContext;
use standalone::collect_standalone_models;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Read filesystem-bound package declarations concurrently, retaining dependency order and
/// keeping an individual package's refusal attached to that package.
fn read_contents(
    requests: &[(&Path, &horizon_mod_package::Manifest, Vec<String>)],
) -> Vec<Result<horizon_mod_package::Content, String>> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let threads = horizon_threads::worker_count().clamp(1, requests.len().max(1));
    let mut done: Vec<_> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some((path, manifest, declared)) = requests.get(index) else {
                            return done;
                        };
                        let content = if manifest.builtin && path.as_os_str().is_empty() {
                            Ok(horizon_mod_package::Content::declared(&manifest.id))
                        } else {
                            horizon_mod_package::Content::read_declaring(path, manifest, declared)
                        };
                        if declared.is_empty()
                            && let Ok(content) = &content
                        {
                            remember_verdict(path, content);
                        }
                        done.push((index, content));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|e| std::panic::resume_unwind(e))
            })
            .collect()
    });
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

#[derive(Default)]
pub(super) struct CodeSwitches {
    disabled: std::collections::BTreeSet<String>,
    applied: std::sync::atomic::AtomicBool,
}

#[derive(Clone, Default)]
pub(super) struct ModsState {
    pub(super) active_condition_root: Option<Arc<horizon_client::mod_content::RootHold>>,
    pub(super) load_condition_candidate: Option<horizon_world::conditions::LoadConditions>,
    /// Flags under which the currently installed content root was prepared.
    pub(super) root_feature_flags: Option<Arc<[String]>>,
    pub(super) load_conditions:
        Arc<std::sync::OnceLock<Result<crate::game::load_conditions::ConditionTable, String>>>,
    pub(super) profession_declarations:
        Arc<std::sync::OnceLock<Vec<(String, mod_api::ProfessionDefinition)>>>,
    pub(super) villager_type_declarations:
        Arc<std::sync::OnceLock<Vec<(String, mod_api::VillagerTypeDefinition)>>>,
    pub(super) villager_types: Arc<
        std::sync::OnceLock<Result<Arc<horizon_client::mobs::villager_types::Registry>, String>>,
    >,
    /// Saved switches gate the first data inventory while registration keeps
    /// its existing startup ordering. Runtime dispatch owns later switches.
    pub(super) code_switches: Option<Arc<CodeSwitches>>,
    /// The original prepared input is fixed for this engine load, shared by
    /// the window and its server. A later data reload must not overlay an
    /// already generated root recursively.
    pub(super) content_base: Arc<std::sync::OnceLock<PathBuf>>,
    /// Shared checks from this launch, including for the integrated server's installed-mod list.
    pub(super) startup_packages: Option<Arc<horizon_mod_package::selection::StartupPackages>>,
    /// `--dev-mod PATH`: content mods always on.
    pub(super) dev: Vec<PathBuf>,
    pub(super) native: std::sync::Arc<horizon_mod_package::runtime::Runtime>,
    pub(super) installation_side: horizon_mod_package::manifest::Side,
    /// Which original jars this run layers: a dedicated server and a headless run leave out
    /// a jar whose `take` names no `data/` (`LaunchArguments::jar_side`).
    pub(super) jar_side: horizon_mod_package::manifest::Side,
    pub(super) overrides_dir: PathBuf,
    pub(super) load_notices: Arc<Mutex<Vec<horizon_mod_package::dependencies::Notice>>>,
    pub(super) selected: std::sync::Arc<[horizon_mod_package::selection::SelectedPackage]>,
    /// The content mods the loaded resources were built with: a switch the
    /// game can apply live moves it to the player's choice (`switch_mods`).
    pub(super) applied: Option<std::collections::BTreeSet<String>>,
    /// A live switch's resource reload is running: when it applied, the server
    /// reloads its data from the new root. Its start, for the log.
    pub(super) live: Option<std::time::Instant>,
    /// The content mods installed, and those of them with only assets and
    /// data (`mod_content::live_switch`): they switch with a world open.
    pub(super) content_ids: std::collections::BTreeSet<String>,
    pub(super) live_ids: std::collections::BTreeSet<String>,
    /// The server's data comes from a root a live switch built, not the one
    /// `res` was loaded from: the world tables are built from it even with no
    /// data pack (`stage_world_tables`).
    pub(super) data_switched: bool,
    /// Structured load refusals, rendered only at the existing Mods-page boundary.
    pub(super) refused: Arc<Mutex<Vec<MissingJar>>>,
    /// Content-only mods whose declarations the content root refused, with why
    /// (`admitted_overlay`): left out of every overlay this selection builds.
    pub(super) content_refused: Arc<Mutex<Vec<(String, String)>>>,
    /// The entries of the mods' datapack registries this world session has published, at the
    /// generation of the load or reload that built them; `None` when no mod declared one.
    pub(super) datapack_registries: Option<Arc<mod_api::DatapackRegistrySet>>,
    /// `Game::mod_data_root`, asked for once: a mod may read settings many times a frame.
    pub(super) data_root: std::sync::OnceLock<PathBuf>,
}

impl ModsState {
    pub(super) fn capture_code_switches(&mut self, disabled: &std::collections::BTreeSet<String>) {
        self.code_switches = Some(Arc::new(CodeSwitches {
            disabled: disabled.clone(),
            applied: Default::default(),
        }));
    }

    fn apply_code_switches(&self, disabled: &std::collections::BTreeSet<String>) {
        for id in mod_api::__private::installed_code_ids() {
            mod_api::__private::set_mod_enabled(id, !disabled.contains(id));
        }
        if let Some(switches) = &self.code_switches {
            switches
                .applied
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }

    pub(in crate::game) fn code_owner_enabled(&self, owner: &str) -> bool {
        let initially_disabled = self.code_switches.as_ref().is_some_and(|switches| {
            !switches.applied.load(std::sync::atomic::Ordering::Acquire)
                && switches.disabled.contains(owner)
        });
        !initially_disabled
            && mod_api::__private::mod_index(owner).is_some_and(mod_api::__private::mod_index_on)
    }

    /// One admission rule for initial composition and later code-only toggles.
    /// Content acceptance belongs to the generation; code admission belongs to
    /// the installed dispatch entries, including their live enabled switches.
    fn enabled_inventory(
        &self,
        accepted_content: impl Fn(&str) -> bool,
    ) -> horizon_mod_package::enabled::EnabledMods {
        let native = self
            .native
            .packages()
            .iter()
            .map(|package| (&package.manifest, true));
        let selected = self.selected.iter().map(|selected| {
            (
                &selected.package.manifest,
                selected.package.manifest.wasm.is_some(),
            )
        });
        horizon_mod_package::enabled::EnabledMods::new(native.chain(selected).filter_map(
            |(manifest, code)| {
                let enabled = if code {
                    self.code_owner_enabled(&manifest.id)
                } else {
                    accepted_content(&manifest.id)
                };
                enabled.then(|| (manifest.id.clone(), manifest.side))
            },
        ))
    }

    pub(super) fn select(
        &mut self,
        game_dir: &std::path::Path,
        enabled: &std::collections::BTreeSet<String>,
    ) {
        self.selected = horizon_mod_package::selection::content_packages_with_snapshot(
            game_dir,
            enabled,
            &self.dev,
            self.startup_packages.as_deref(),
        )
        .filter(|selected| {
            let id = &selected.package.manifest.id;
            // A refused wasm mod's content stays out with its code.
            !self.native.built().iter().any(|built| built.id == *id)
                && !crate::entry::code_startup_refused(id)
        })
        .collect();
        self.refused = Default::default();
        self.content_refused = Default::default();
    }

    /// Leaves `refused`'s mod out of the overlays from here on, when it is a
    /// content-only mod not refused already: a code mod's content stays with its code.
    fn refuse_content(&self, refused: &horizon_client::mod_content::ContentModRefused) -> bool {
        let content_only = self.selected.iter().any(|selected| {
            let manifest = &selected.package.manifest;
            manifest.id == refused.id && manifest.wasm.is_none() && manifest.native.is_none()
        });
        let mut list = self.content_refused.lock().unwrap();
        if !content_only || list.iter().any(|(id, _)| *id == refused.id) {
            return false;
        }
        list.push((refused.id.clone(), refused.to_string()));
        true
    }

    pub(super) fn stage_enabled_inventory(
        &self,
        current_resources: &std::path::Path,
        vanilla_root: &std::path::Path,
    ) -> horizon_client::Result<Option<horizon_assets::resource_source::ResourceRoot>> {
        let previous = horizon_mod_package::enabled::EnabledMods::read(current_resources)?;
        let next = self.enabled_inventory(|id| previous.client_ids().any(|loaded| loaded == id));
        if previous == next && !self.condition_root_needs_reload() {
            return Ok(None);
        }
        let base = self
            .content_base
            .get()
            .cloned()
            .unwrap_or_else(|| vanilla_root.to_path_buf());
        let jars = horizon_client::logging::game_home().join("jars");
        Ok(Some(content_overlay(&base, self, &jars)?.root))
    }

    fn report_refusals(&self, rows: &mut [Installed]) {
        let refused = self.refused.lock().unwrap();
        for row in rows {
            let problems: Vec<_> = refused
                .iter()
                .filter(|missing| missing.owners.contains(&row.id))
                .map(ToString::to_string)
                .chain(
                    (self.content_refused.lock().unwrap().iter())
                        .filter(|(id, _)| *id == row.id)
                        .map(|(_, why)| lang::tr("horizon.mods.screen.not_loaded", &[why])),
                )
                .collect();
            if !problems.is_empty() {
                row.problem = Some(problems.join("\n"));
            }
        }
    }
}

mod item_data_load;
pub(super) use item_data_load::{LoadRole, load_item_data};

/// The built-in registries' names in ID order, with Horizon's own data components.
fn builtin_registry_names(root: &Path) -> horizon_client::Result<BTreeMap<String, Vec<String>>> {
    let mut registries: BTreeMap<_, _> = builtin_registries(root)?
        .registries
        .into_iter()
        .map(|(name, ids)| (name, ids.names))
        .collect();
    if let Some(types) = registries.get_mut("minecraft:data_component_type") {
        types.extend(horizon_protocol::item::custom::entries().map(|(_, name)| name.to_owned()));
    }
    Ok(registries)
}

/// Capture registration's stable registries, settings and stock capability type owners.
pub(super) fn install_registration_data(root: &Path) -> horizon_client::Result<()> {
    let packages = mod_api::__private::loaded_mods();
    let directory = Game::game_dir();
    #[cfg(unix)]
    let directory = {
        use std::os::unix::ffi::OsStrExt;
        mod_api::InstanceDirectory::Unix(directory.as_os_str().as_bytes().to_vec())
    };
    #[cfg(windows)]
    let directory = {
        use std::os::windows::ffi::OsStrExt;
        mod_api::InstanceDirectory::Windows(directory.as_os_str().encode_wide().collect())
    };
    (horizon_engine_slots::platform()?.install_registration_data)(
        mod_api::__private::RegistrationData::new(
            builtin_registry_names(root)?,
            horizon_world::native_load_context::capture_settings(
                &Game::mod_data_root(),
                packages.ids(),
            ),
            directory,
            crate::entry::runtime_environment::get().clone(),
        )
        .with_capability_coverage(coverage::builtin, coverage::block_entity)
        .with_entity_living(coverage::entity_type_is_living),
    );
    Ok(())
}

fn builtin_registries(root: &Path) -> horizon_client::Result<horizon_protocol::registry::Builtin> {
    let path = horizon_protocol::registry::Builtin::require(root)?;
    Ok(horizon_protocol::registry::Builtin::load(&path)?)
}

/// Freeze native component IDs before reading content or opening a connection.
/// With no mod registering any, nothing is installed, which every reader
/// treats as no custom components, and `registries.json` isn't read.
pub(super) fn register_components(root: &std::path::Path) -> horizon_client::Result<()> {
    let mut names = Vec::new();
    Game::native_component_types(&RegistrationContext::new(), &mut names);
    if names.is_empty() {
        return Ok(());
    }
    let builtin = builtin_registries(root)?;
    let types = builtin
        .get("minecraft:data_component_type")
        .ok_or("missing data component registry")?;
    let first = i32::try_from(types.names.len())?;
    horizon_client::mod_content::install_components(first, names)
        .map_err(|error| format!("invalid native component registration: {error}"))?;
    Ok(())
}

/// Finish every once-only content declaration on the registration thread.
pub(super) fn freeze_declarations() -> horizon_client::Result<()> {
    let declared = native_declared();
    if !declared.errors.is_empty() {
        return Err(declared.errors.join("\n").into());
    }
    Ok(())
}

// Included in modding/mods/mod.rs to preserve its existing module scope.

#[derive(Clone)]
struct NativeDeclared {
    errors: Vec<String>,
    blocks: Vec<horizon_mod_package::content::Block>,
    items: Vec<horizon_mod_package::content::Item>,
    types: Vec<horizon_mod_package::content::BlockEntityType>,
    fluids: Vec<horizon_mod_package::content::FluidLook>,
    /// Vanilla block shapes from code, each with the mod that declared it.
    vanilla_shapes: Vec<(
        &'static str,
        horizon_mod_package::content::VanillaBlockShapes,
    )>,
}

/// The same native declarations serve startup and every pack reload.
fn native_declared() -> std::borrow::Cow<'static, NativeDeclared> {
    let collect = || {
        let (mut blocks, mut items) = (Vec::new(), Vec::new());
        let context = RegistrationContext::new();
        Game::native_blocks(&context, &mut blocks);
        Game::native_items(&context, &mut items);
        let mut shapes = Vec::new();
        Game::native_vanilla_block_shapes(&context, &mut shapes);
        let mut errors = mod_api::__private::take_declaration_refusals(&context);
        let types = super::api_values::block_entity_declarations();
        use super::api_values::TryIntoEngine;
        let mut blocks: Vec<horizon_mod_package::content::Block> = blocks
            .iter()
            .filter_map(|v| {
                v.try_into_engine(&())
                    .map_err(|e| {
                        errors.push(format!(
                            "native blocks and items of {}: {e}",
                            v.id.split(':').next().unwrap_or("")
                        ))
                    })
                    .ok()
            })
            .collect();
        let items: Vec<horizon_mod_package::content::Item> = items
            .iter()
            .filter_map(|v| {
                v.try_into_engine(&())
                    .map_err(|e| {
                        errors.push(format!(
                            "native blocks and items of {}: {e}",
                            v.id.split(':').next().unwrap_or("")
                        ))
                    })
                    .ok()
            })
            .collect();
        let vanilla_shapes = shapes
            .iter()
            .filter_map(|answered| {
                answered
                    .answer
                    .try_into_engine(&())
                    .map(|shapes| (answered.mod_id, shapes))
                    .map_err(|e| {
                        errors.push(format!("vanilla block shapes of {}: {e}", answered.mod_id))
                    })
                    .ok()
            })
            .collect();
        let fluids: Vec<_> = mod_api::__private::declared_world_fluids()
            .iter()
            .map(|draft| draft.try_into_engine(&()).unwrap())
            .collect();
        blocks.extend(fluids.iter().filter_map(|f| f.world_block()));
        NativeDeclared {
            errors,
            blocks,
            items,
            types,
            fluids,
            vanilla_shapes,
        }
    };
    // Production freezes one loaded mod set for startup and reload. Tests replace
    // that set in thread-local scopes, so a process-wide snapshot would retain
    // whichever fixture reached content loading first, even on another thread.
    #[cfg(not(test))]
    {
        static DECLARED: std::sync::OnceLock<NativeDeclared> = std::sync::OnceLock::new();
        std::borrow::Cow::Borrowed(DECLARED.get_or_init(collect))
    }
    #[cfg(test)]
    {
        std::borrow::Cow::Owned(collect())
    }
}
/// The native mods' standalone models (`native_standalone_models`), set once
/// before the resources first load.
pub(super) fn register_standalone_models(role: ExecutionRole) {
    if let Some(names) = collect_standalone_models(role) {
        horizon_client::models::register_standalone(names);
    }
    register_fluid_models(role);
}

/// Recollect before each resource bake, retaining registration-phase attribution.
pub(super) fn register_fluid_models(role: ExecutionRole) {
    if let Some(models) = collect_fluid_models(role) {
        horizon_client::fluid_models::register(models);
    }
}

fn collect_fluid_models(
    role: ExecutionRole,
) -> Option<Vec<horizon_mod_package::content::FluidModel>> {
    if !role.is_client() {
        return None;
    }
    let mut models = Vec::new();
    Game::native_register_fluid_models(&RegistrationContext::new(), &mut models);
    Some(
        models
            .into_iter()
            .map(|model| horizon_mod_package::content::FluidModel {
                fluid: model.fluid,
                still: model.still,
                flowing: model.flowing,
                overlay: model.overlay,
                tint: model.tint,
            })
            .collect(),
    )
}

pub(super) fn collect_key_mappings<'declared>(
    role: ExecutionRole,
    declared: &'declared [(&'static str, mod_api::KeyRegistration)],
) -> &'declared [(&'static str, mod_api::KeyRegistration)] {
    if role.is_client() { declared } else { &[] }
}

/// The native mods' entity model layers (`native_register_layer_definitions`), kept
/// once at start for `bake_layer`, then their skull types (`native_create_skull_models`), baked
/// once from those layers (or vanilla's under `vanilla_root`), so `minecraft:head` item models may
/// name their kinds.
pub(super) fn register_layer_definitions(role: ExecutionRole, vanilla_root: &std::path::Path) {
    if !role.is_client() {
        return;
    }
    let mut layers = Vec::new();
    Game::native_register_layer_definitions(&RegistrationContext::new(), &mut layers);
    horizon_client::mobs::model_layers::register(layers);
    let mut models = Vec::new();
    Game::native_create_skull_models(&RegistrationContext::new(), &mut models);
    horizon_client::skull_models::register(models, vanilla_root);
}
/// The native mods' F3 debug entries (`native_register_debug_entries`), kept once at start.
pub(super) fn register_debug_entries(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut entries = Vec::new();
    Game::native_register_debug_entries(&RegistrationContext::new(), &mut entries);
    horizon_client::debug_entries::register(entries);
}
/// The native mods' map decoration types (`native_map_decoration_types`), frozen once at start on
/// every side.
pub(super) fn register_map_decoration_types() {
    let mut types = Vec::new();
    Game::native_map_decoration_types(&RegistrationContext::new(), &mut types);
    horizon_client::map_decoration_types::register(types, Game::is_vanilla_decoration_sprite);
}
/// The native mods' HUD layers (`native_register_gui_layers`) and elements
/// (`native_register_hud_elements`), placed among vanilla's once at start.
pub(super) fn register_gui_layers(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut layers = Vec::new();
    Game::native_register_gui_layers(&RegistrationContext::new(), &mut layers);
    let mut elements = Vec::new();
    Game::native_register_hud_elements(&RegistrationContext::new(), &mut elements);
    horizon_client::gui_layers::register(layers, elements);
}
/// The native mods' debug renderers now (`native_register_debug_renderers`), asked at each
/// refresh of the list (`Game::refresh_debug_renderers`).
pub(super) fn debug_renderers(role: ExecutionRole) -> Vec<mod_api::DebugRenderer> {
    let mut renderers = Vec::new();
    if role.is_client() {
        Game::native_register_debug_renderers(&RegistrationContext::new(), &mut renderers);
    }
    renderers
}
/// The native mods' numeric item model properties
/// (`native_register_range_select_item_model_property`), kept once at start, before
/// resources load, so `range_dispatch` models on them read the mod's number.
pub(super) fn register_range_select_item_model_properties(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut properties = Vec::new();
    Game::native_register_range_select_item_model_property(
        &RegistrationContext::new(),
        &mut properties,
    );
    horizon_assets::item_model::register_range_properties(properties);
}
/// The native mods' categorical item model properties
/// (`native_register_select_item_model_property`), kept once at start, before resources
/// load, so `select` models on them read the mod's value.
pub(super) fn register_select_item_model_properties(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut properties = Vec::new();
    Game::native_register_select_item_model_property(&RegistrationContext::new(), &mut properties);
    horizon_assets::item_model::register_select_properties(properties);
}
/// The types native mods register for resource definitions, kept once at start, before
/// resources load: item tint sources (`native_register_item_tint_sources`), so `tints` entries on
/// them read the mod's colour; atlas sprite sources (`native_register_sprite_sources`), so atlas
/// definitions' entries on them list the mod's sprites; model loaders
/// (`native_register_model_loaders`), so models naming one get the mod's quads; item model node
/// types (`native_register_item_models`), so item definitions' nodes of them draw what the mod
/// answers; and animation targets and interpolations (`native_register_json_animation_types`), so
/// animation files may name them.
/// Block-state
/// definition types (`native_register_block_state_models`), so blockstate files naming one get
/// the models the mod picks; and special item model renderers
/// (`native_register_special_model_renderer`), so special models of their types draw what the
/// mod answers.
pub(super) fn register_resource_sources(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut sources = Vec::new();
    Game::native_register_item_tint_sources(&RegistrationContext::new(), &mut sources);
    horizon_assets::item_model::register_tint_sources(sources);
    let mut sources = Vec::new();
    Game::native_register_sprite_sources(&RegistrationContext::new(), &mut sources);
    horizon_client_render::mod_sprite_sources::register(sources);
    let mut loaders = Vec::new();
    Game::native_register_model_loaders(&RegistrationContext::new(), &mut loaders);
    horizon_client_render::mod_model_loaders::register(loaders);
    let mut models = Vec::new();
    Game::native_register_item_models(&RegistrationContext::new(), &mut models);
    horizon_assets::item_model::register_item_models(models);
    let mut types = Vec::new();
    Game::native_register_json_animation_types(&RegistrationContext::new(), &mut types);
    horizon_client_render::mod_animations::register(types);
    let mut definitions = Vec::new();
    Game::native_register_block_state_models(&RegistrationContext::new(), &mut definitions);
    horizon_client_render::mod_block_state_models::register(definitions);
    register_special_model_renderers();
}
/// The native mods' special item model renderers (`native_register_special_model_renderer`),
/// kept once at start, before resources load: their types are what a `minecraft:special` model
/// may name besides vanilla's, or in place of one. A later registration of a type replaces the
/// earlier one, and the log names both mods.
fn register_special_model_renderers() {
    let mut registry = mod_api::SpecialModelRendererRegistry::default();
    Game::native_register_special_model_renderer(&RegistrationContext::new(), &mut registry);
    for (kind, owner) in registry.initial_owners() {
        if horizon_assets::item_model::SpecialModel::is_builtin_type(kind) {
            log::warn!(
                "Horizon: special model type {kind} registered by the game is replaced by {}'s registration",
                owner.unwrap_or("the game")
            );
        }
    }
    let (mut renderers, replaced) = registry.into_renderers_with_context();
    for replaced in replaced {
        let name = |id: Option<&str>| id.unwrap_or("the game").to_owned();
        log::warn!(
            "Horizon: special model type {} registered by {} is replaced by {}'s registration",
            replaced.kind,
            name(replaced.earlier),
            name(replaced.later)
        );
    }
    // In slot order: the types' models resolve to these slots as they decode.
    let kept = horizon_assets::item_model::register_special_model_types(
        renderers.keys().cloned().collect(),
    );
    super::native_special_renderers::register_with_context(
        kept.into_iter()
            .filter_map(|kind| {
                renderers
                    .remove(&kind)
                    .map(|(context, renderer)| (kind, context, renderer))
            })
            .collect(),
    );
}
/// The client presentation registrations, kept once at start, before resources load: the
/// dimension transition screens, the entity spectator shaders, the render pipelines and the entity
/// renderers.
pub(super) fn register_client_presentations(role: ExecutionRole) {
    register_preset_editors(role);
    register_dimension_transition_screens(role);
    register_entity_spectator_shaders(role);
    register_render_pipelines(role);
    register_entity_render_state_modifiers(role);
    register_entity_renderers(role);
    register_world_warp(role);
}

/// Install a mod's world warp once at start, before the first renderer builds the world shaders
/// with it (`gfx::world_warp::install`). A shape the renderer refuses is logged and the world is
/// drawn flat.
fn register_world_warp(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let Some(shape) = Game::world_warp_shape() else {
        return;
    };
    if let Err(error) = horizon_client::gfx::world_warp::install(shape) {
        log::error!("Horizon: the world warp a mod supplies is not installed: {error}");
    }
}

/// Resolve client dimension-transition registrations once, before the first level opens.
fn register_dimension_transition_screens(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut screens = Vec::new();
    Game::native_register_dimension_transition_screen(&RegistrationContext::new(), &mut screens);
    horizon_client_render::dimension_transition::register(screens);
}

/// Resolve client spectator post-effect registrations once, before the first level opens.
pub(super) fn register_entity_spectator_shaders(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut shaders = Vec::new();
    Game::native_register_entity_spectator_shaders(&RegistrationContext::new(), &mut shaders);
    horizon_client_render::spectator_shaders::register(shaders);
}

pub(super) fn register_preset_editors(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut editors = Vec::new();
    Game::native_register_preset_editors(&RegistrationContext::new(), &mut editors);
    horizon_client::title::preset_editors::register(editors);
}

/// Keep the mods' render pipeline registrations once at startup, before resources load: every
/// load builds them from its own shader files.
pub(super) fn register_render_pipelines(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut pipelines = Vec::new();
    Game::native_register_render_pipelines(&RegistrationContext::new(), &mut pipelines);
    horizon_client_render::mod_pipelines::register(pipelines);
}

/// The native mods' meshing registrations, kept once at start, before resources load: colour
/// resolvers, then the block tint sources that read them, then section geometry renderers and
/// face sprite pickers.
pub(super) fn register_meshing(role: ExecutionRole) {
    register_color_resolvers(role);
    register_block_tint_sources(role);
    add_section_geometry(role);
    register_face_sprite_pickers(role);
    register_skin_processors(role);
}

/// The native mods' colour resolvers (`native_register_color_resolvers`), kept once at start,
/// before the block tint sources that read them and before resources load.
fn register_color_resolvers(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut registry = mod_api::ColorResolverRegistry::default();
    Game::native_register_color_resolvers(&RegistrationContext::new(), &mut registry);
    horizon_client::mesher::register_color_resolvers(registry.into_resolvers());
}

/// The native mods' block tint sources (`native_register_block_tint_sources`), kept once at
/// start, before resources load; every resource load applies them to its mesh tables.
fn register_block_tint_sources(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut registry = mod_api::BlockTintRegistry::default();
    Game::native_register_block_tint_sources(&RegistrationContext::new(), &mut registry);
    horizon_client::mesher::register_block_tint_sources(registry.into_layers());
}
/// The native mods' section geometry renderers (`native_add_section_geometry`), kept once at
/// start, before resources load; every mesh of a section asks them to add their quads.
fn add_section_geometry(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut registry = mod_api::SectionGeometryRegistry::default();
    Game::native_add_section_geometry(&RegistrationContext::new(), &mut registry);
    horizon_client::mesher::register_section_geometry(registry.into_renderers());
}
/// The native mods' face sprite pickers (`native_register_face_sprite_pickers`), kept once at
/// start, before resources load; every resource load puts their sprites in the block atlas and
/// every mesh of a section asks them for their blocks' faces.
fn register_face_sprite_pickers(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut registry = mod_api::FaceSpritePickerRegistry::default();
    Game::native_register_face_sprite_pickers(&RegistrationContext::new(), &mut registry);
    horizon_client::mesher::register_face_sprite_pickers(registry.into_registrations());
}
/// The native mods' entity render-state modifiers, kept once at start, before resources load.
fn register_entity_render_state_modifiers(role: ExecutionRole) {
    if role.is_client() {
        super::native_entity_render_state_modifiers::register_from_mods();
    }
}
/// The native mods' skin processors (`native_register_skin_processors`), kept once at start, before
/// resources load; every skin the game refuses is offered to them.
fn register_skin_processors(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut registry = mod_api::SkinProcessorRegistry::default();
    Game::native_register_skin_processors(&RegistrationContext::new(), &mut registry);
    horizon_client::skins::register_skin_processors(registry.into_processors());
}
/// The native mods' entity renderers (`native_register_entity_renderers`), kept once at start,
/// before resources load; every resource load resolves each type's renderer.
pub(super) fn register_entity_renderers(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut registry = mod_api::EntityRendererRegistry::default();
    Game::native_register_entity_renderers(&RegistrationContext::new(), &mut registry);
    super::native_entity_renderers::register(registry.into_renderers());
}
/// The native mods' particle providers (`native_register_particle_providers`) and render groups
/// (`native_register_particle_groups`), kept once at start, before resources load; every particle
/// sprite-set load resolves each type's provider and group.
pub(super) fn register_particles(role: ExecutionRole) {
    if !role.is_client() {
        return;
    }
    let mut registry = mod_api::ParticleProviderRegistry::default();
    Game::native_register_particle_providers(&RegistrationContext::new(), &mut registry);
    horizon_client::particles::register_particle_providers(registry.into_providers());
    let mut groups = Vec::new();
    Game::native_register_particle_groups(&RegistrationContext::new(), &mut groups);
    horizon_client::particles::register_particle_groups(groups);
}

// Included in modding/mods/mod.rs to preserve its existing module scope.

/// `root` with the content mods that are on layered over it
/// (docs/modpacks.md): their blocks, items, data and assets. Read once at
/// start, before the resources load; a mod whose content is refused is left
/// out here and its row on the Mods page says why.
/// The merged content root and the accepted content mods behind it, before
/// any process-wide registration. A caller that only reads the overlay (the
/// reload tests) must not freeze the mod registries for the rest of the
/// process.
pub(super) struct ContentOverlay {
    /// The root with the mods' content merged in.
    pub(super) root: horizon_assets::resource_source::ResourceRoot,
    /// The accepted content mods, in overlay order.
    pub(super) mods: Vec<horizon_client::mod_content::ContentMod>,
    /// The protocol entries of the accepted mods.
    pub(super) announced: Vec<horizon_protocol::mod_list::Entry>,
    /// Whether the protocol's local mod list is still unset.
    pub(super) announce: bool,
    /// The accepted content-only mods, each with its version, for the worlds saved to record.
    pub(super) content_mods: Vec<horizon_client::save::level_mods::ModRecord>,
}

/// Builds the content overlay: every enabled or dev content mod's files
/// merged over `root`. Registration of what the mods declare is
/// [`content_root`]'s step.
pub(super) fn content_overlay(
    root: &std::path::Path,
    sources: &ModsState,
    jar_store: &std::path::Path,
) -> horizon_client::Result<ContentOverlay> {
    use horizon_client::mod_content::{self, ContentMod};
    let here = std::env::current_dir().unwrap_or_default();
    let original_base = root.to_owned();

    let requirements = jar_requirements_for(
        sources.jar_side,
        sources
            .native
            .packages()
            .iter()
            .map(|p| &p.manifest)
            .chain(sources.selected.iter().map(|p| &p.package.manifest))
            .map(|m| (m.id.as_str(), m.jar.as_slice())),
    )?;
    let refused = missing_jars(jar_store, &requirements)?;
    *sources.refused.lock().unwrap() = refused.clone();
    if let Some(missing) = refused.iter().find(|missing| {
        missing
            .owners
            .iter()
            .any(|id| sources.native.built().iter().any(|built| built.id == id))
    }) {
        return Err(missing.clone().into());
    }

    let mut known = None;
    let mut mods: Vec<ContentMod> = Vec::new();
    let mut content_mods = Vec::new();
    let announce = !horizon_protocol::mod_list::is_set();
    let mut announced: Vec<_> = if announce {
        sources
            .native
            .built()
            .iter()
            .map(|m| announced_entry(m.id, m.version, m.side))
            .collect()
    } else {
        Vec::new()
    };
    struct PackageSource<'a> {
        path: &'a std::path::Path,
        manifest: &'a horizon_mod_package::Manifest,
        content_only: bool,
    }
    let native = sources.native.packages().iter().map(|p| PackageSource {
        path: &p.path,
        manifest: &p.manifest,
        content_only: false,
    });
    let content = sources.selected.iter().map(|p| PackageSource {
        path: &p.path,
        manifest: &p.package.manifest,
        content_only: true,
    });
    let mut seen = std::collections::HashSet::new();
    let packages: Vec<_> = native
        .chain(content)
        .filter(|source| {
            !refused
                .iter()
                .any(|missing| missing.owners.contains(&source.manifest.id))
        })
        .filter(|source| {
            !(sources.content_refused.lock().unwrap().iter())
                .any(|(id, _)| *id == source.manifest.id)
        })
        .filter(|source| {
            let code = source.manifest.native.is_some() || source.manifest.wasm.is_some();
            !code || seen.insert(source.manifest.id.as_str())
        })
        .collect();
    let manifests: Vec<_> = packages.iter().map(|source| source.manifest).collect();
    let overrides = horizon_mod_package::dependencies::Overrides::read(&sources.overrides_dir)?;
    let resolution = horizon_mod_package::dependencies::resolve_manifests(
        &manifests,
        sources.installation_side,
        &overrides,
    )
    .map_err(|error| error.to_string())?;
    let order = resolution.order;
    // Hooks are queried on the calling thread, never from a content reader.
    let native = native_declared();
    let requests: Vec<_> = order
        .iter()
        .map(|&index| {
            let source = &packages[index];
            let mut declared =
                super::native_content_items::owned_item_ids(source.manifest, &native.items);
            declared.extend(native.fluids.iter().filter_map(|fluid| {
                let (ns, _) = fluid.id.split_once(':')?;
                source
                    .manifest
                    .owned_namespaces()
                    .any(|owned| owned == ns)
                    .then(|| fluid.bucket_id())?
            }));
            (source.path, source.manifest, declared)
        })
        .collect();
    let read = read_contents(&requests);
    for (index, content) in order.into_iter().zip(read) {
        let source = &packages[index];
        let m = source.manifest;
        let content = match content {
            Ok(content) => content,
            Err(e) => {
                log::warn!("Horizon: mod {} content not loaded: {e}", m.id);
                continue;
            }
        };
        // What every client must have refuses a server package outright, code or content alone.
        if let Some(e) = content.server_only_refusal(m) {
            return Err(e.into());
        }
        let known = match &mut known {
            Some(types) => types,
            None => match mod_content::known_components(root) {
                Ok(types) => known.insert(types),
                Err(e) => {
                    log::warn!("Horizon: content mods not loaded: {e}");
                    return Err(e);
                }
            },
        };
        let candidate = ContentMod {
            id: m.id.clone(),
            content,
            jars: (m.jar.iter())
                .filter(|jar| jar.needed_on(sources.jar_side))
                .cloned()
                .collect(),
        };
        match mod_content::accept_mod(&mut mods, candidate, known) {
            Ok(_) if source.content_only => {
                content_mods.push(horizon_client::save::level_mods::ModRecord {
                    id: m.id.clone(),
                    version: m.version.clone(),
                });
                if announce {
                    announced.push(announced_entry(&m.id, &m.version, m.side));
                }
            }
            Ok(_) => {}
            Err(e) => log::warn!("Horizon: mod {} content not loaded: {e}", m.id),
        }
    }
    let NativeDeclared {
        errors,
        blocks,
        items,
        types,
        fluids,
        vanilla_shapes,
    } = &*native;
    if !errors.is_empty() {
        return Err(errors.join("\n").into());
    }
    let mut items = std::borrow::Cow::Borrowed(items);
    for fluid in fluids {
        if let Some(bucket) = mod_content::native_world_bucket(&mods, fluid)? {
            items.to_mut().push(bucket);
        }
    }
    let declared_ids = (blocks.iter().map(|b| ("block", b.id.as_str())))
        .chain(items.iter().map(|i| ("item", i.id.as_str())))
        .chain(types.iter().map(|t| ("block entity type", t.id.as_str())))
        .chain(fluids.iter().map(|f| ("fluid", f.id.as_str())));
    for m in packages.iter().map(|s| s.manifest) {
        if m.side != horizon_mod_package::manifest::Side::Both {
            for (hook, name) in [
                (mod_api::HookId::PowderSnowWalkable, "powder_snow_walkable"),
                (mod_api::HookId::EntityGravity, "entity_gravity"),
            ] {
                if mod_api::__private::subscribes_to(&m.id, hook) {
                    return Err(format!(
                        "{}: {name} changes predicted movement and requires side = \"both\"",
                        m.id
                    )
                    .into());
                }
            }
        }
        if let Some(e) = m.server_only_declaration(declared_ids.clone()) {
            return Err(e.into());
        }
        let side_label = match m.side {
            horizon_mod_package::manifest::Side::Server => Some("server"),
            horizon_mod_package::manifest::Side::BothOptional => Some("both_optional"),
            _ => None,
        };
        if let Some(label) = side_label
            && vanilla_shapes.iter().any(|(id, _)| *id == m.id)
        {
            return Err(format!(
                "{}: a side = \"{label}\" mod declares vanilla block shapes, which every client                  must have; declare side = \"both\"",
                m.id
            )
            .into());
        }
        if m.side == horizon_mod_package::manifest::Side::Server
            && let Some(requirement) = mod_api::__private::client_requirement(&m.id)
        {
            return Err(format!(
                "{}: a side = \"server\" mod {requirement}; declare side = \"both\"",
                m.id
            )
            .into());
        }
        if m.side == horizon_mod_package::manifest::Side::BothOptional
            && let Some(requirement) = mod_api::__private::required_payload(&m.id)
        {
            return Err(format!(
                "{}: a side = \"both_optional\" mod {requirement}; make the payload optional",
                m.id
            )
            .into());
        }
    }
    if !blocks.is_empty() || !items.is_empty() || !types.is_empty() {
        let known = match &mut known {
            Some(types) => types,
            None => known.insert(mod_content::known_components(root)?),
        };
        let errors = mod_content::accept_declared(&mut mods, blocks, &items, types, known);
        if !errors.is_empty() {
            return Err(errors.join("\n").into());
        }
        mod_content::accept_world_fluids(&mut mods, fluids);
        // A file item's remainder named a code-declared item that was refused: that mod
        // alone is left out, not every content mod through the overlay's check.
        for e in mod_content::drop_dangling_remainders(&mut mods) {
            log::warn!("Horizon: {e}");
        }
    }
    if !vanilla_shapes.is_empty() {
        let errors = mod_content::accept_vanilla_shapes(&mut mods, vanilla_shapes);
        if !errors.is_empty() {
            return Err(errors.join("\n").into());
        }
    }
    // Content validation may refuse a package. Revalidate against what really
    // loaded so dependents cannot start with a missing required content mod.
    let loaded: Vec<_> = manifests
        .into_iter()
        .filter(|package| {
            mods.iter().any(|content| content.id == package.id)
                || sources
                    .native
                    .built()
                    .iter()
                    .any(|native| native.id == package.id)
        })
        .collect();
    let resolved = horizon_mod_package::dependencies::resolve_manifests(
        &loaded,
        sources.installation_side,
        &overrides,
    )
    .map_err(|error| error.to_string())?;
    let cache = here.join(".horizon-cache");
    // Content admission and the live code-dispatch boundary jointly determine
    // what loaded. Namespaces and raw startup metadata cannot answer this.
    let inventory = sources.enabled_inventory(|id| mods.iter().any(|loaded| loaded.id == id));
    let prepared = super::load_conditions::content_root_with_conditions(
        root, jar_store, &mods, &cache, &inventory, sources,
    )?;
    let root = mod_content::resolved_resources(root, prepared, jar_store, &mods, cache)?;
    let _ = sources.content_base.set(original_base);
    *sources.load_notices.lock().unwrap() = resolved.warnings;
    Ok(ContentOverlay {
        root,
        mods,
        announced,
        announce,
        content_mods,
    })
}

/// [`content_overlay`] without the content-only mods whose declarations it refuses
/// (an unknown template or sound block, ...): each is left out and the overlay built
/// again, so one bad mod doesn't stop the game; its row on the Mods page says why.
fn admitted_overlay(
    root: &std::path::Path,
    sources: &ModsState,
    jar_store: &std::path::Path,
) -> horizon_client::Result<ContentOverlay> {
    loop {
        let error = match content_overlay(root, sources, jar_store) {
            Ok(overlay) => return Ok(overlay),
            Err(error) => error,
        };
        match error.downcast_ref::<horizon_client::mod_content::ContentModRefused>() {
            Some(refused) if sources.refuse_content(refused) => {
                log::warn!("Horizon: mod {} not loaded: {refused}", refused.id);
            }
            _ => return Err(error),
        }
    }
}

pub(in crate::game) fn resolve_particle_providers(
    source: &horizon_assets::resource_source::ResourceSource,
) -> Result<(), String> {
    if mod_api::__private::particles_resolved() {
        return Ok(());
    }
    // Resolve all particle providers once, alongside the other load-owned registries.
    let mut particles: Vec<String> = horizon_client::particles::ParticleType::ALL
        .iter()
        .map(|ty| format!("minecraft:{}", ty.name()))
        .collect();
    particles.extend(
        source
            .list_under("assets", &["particles"])
            .into_iter()
            .filter_map(|path| {
                let path = path.strip_prefix("assets/")?;
                let (namespace, path) = path.split_once("/particles/")?;
                let path = path.strip_suffix(".json")?;
                let id = format!("{namespace}:{path}");
                mod_api::Identifier::parse_namespaced(&id)?;
                // A vanilla-namespace file the game has no particle for is a leftover of an
                // older resource extraction, not a mod's declaration: skip it, never refuse startup.
                if namespace == "minecraft"
                    && horizon_client::particles::ParticleType::from_name(&id).is_none()
                {
                    log::warn!("Horizon: ignoring {id}: no such vanilla particle in this version");
                    return None;
                }
                Some(id)
            }),
    );
    mod_api::__private::resolve_particles(particles.iter().map(String::as_str), |id| {
        horizon_client::particles::ParticleType::from_name(id)
            .map(|ty| mod_api::__private::ParticleKind::Vanilla(ty as u32))
            .or_else(|| {
                (!id.starts_with("minecraft:")).then_some(mod_api::__private::ParticleKind::Custom)
            })
    })
    .map_err(|errors| errors.join("\n"))?;
    Ok(())
}

/// What the mods' `without_mod` fields name, as declared: the resources' load keeps the ones
/// whose vanilla id exists (`level_mods::Replacements::resolve`). A block's own item follows
/// its block.
fn declared_replacements(
    mods: &[horizon_client::mod_content::ContentMod],
) -> horizon_client::save::level_mods::Replacements {
    let mut declared = horizon_client::save::level_mods::Replacements::default();
    for content in mods.iter().map(|m| &m.content) {
        declared.blocks.extend(content.blocks_without_mod.clone());
        declared.items.extend(content.items_without_mod.clone());
        declared.items.extend(
            (content.blocks.iter())
                .filter(|block| block.item)
                .filter_map(|block| {
                    let to = content.blocks_without_mod.get(&block.id)?;
                    Some((block.id.clone(), to.clone()))
                }),
        );
    }
    declared
}

/// The content root with everything the mods declare registered against the
/// process: block entities, mob effects, entity and menu types, fluid looks,
/// and the protocol's local mod list, each set once.
pub(super) fn content_root(
    root: &std::path::Path,
    sources: &ModsState,
) -> horizon_client::Result<horizon_assets::resource_source::ResourceRoot> {
    let _step = horizon_client::spans::startup::step("mods.content_root");
    let jar_store = horizon_client::logging::game_home().join("jars");
    let overlay = {
        let _step = horizon_client::spans::startup::step("mods.overlay");
        admitted_overlay(root, sources, &jar_store)?
    };
    let jarless = sources.refused.lock().unwrap().clone();
    let refused = sources.content_refused.lock().unwrap().clone();
    horizon_client::save::level_mods::leave_out(
        (jarless.into_iter().flat_map(|missing| missing.owners))
            .chain(refused.into_iter().map(|(id, _)| id)),
    );
    // A cached file only a parser finds damaged: the cache goes, to be built again.
    let prepared = overlay.root.prepared().to_path_buf();
    register_content(root, overlay).map_err(|error| {
        horizon_client::mod_content::discard_if_named(&prepared, &error.to_string())
            .map_or(error, Into::into)
    })
}

// Included in modding/mods/mod.rs to preserve its existing module scope.

/// [`content_root`]'s registrations from the overlay it built.
fn register_content(
    root: &std::path::Path,
    overlay: ContentOverlay,
) -> horizon_client::Result<horizon_assets::resource_source::ResourceRoot> {
    let world_fluids = horizon_client::mod_content::register_world_fluids(&overlay.mods)?;
    register_block_entity_types(overlay.root.prepared(), &overlay.mods)?;
    if overlay.announce {
        horizon_protocol::mod_list::set_local(overlay.announced);
    }
    // What every level.dat saved from here on records, and what a world is checked against
    // before it opens (`level_mods`).
    horizon_client::save::level_mods::set_content_mods(Some(overlay.content_mods));
    horizon_client::save::level_mods::set_replacements(Some(declared_replacements(&overlay.mods)));
    if overlay.root.prepared() != root {
        log::info!(
            "Horizon: content from {} mod(s) in {}",
            overlay.mods.len(),
            overlay.root.prepared().display()
        );
    }
    // Only the mods' own HUD textures may lose resolution to fit the atlas.
    horizon_client::hud::set_mod_namespaces(
        overlay
            .mods
            .iter()
            .flat_map(|m| m.content.namespaces.iter().cloned())
            .collect(),
    );
    super::code_block_owners::stage(
        overlay.root.prepared(),
        overlay
            .mods
            .iter()
            .map(|m| (m.id.as_str(), &m.content.namespaces[..])),
    );
    register_mob_effects(overlay.root.prepared(), &overlay.mods)?;
    register_potions(&overlay.mods)?;
    resolve_particle_providers(overlay.root.source())?;
    mod_api::__private::resolve_effects(
        horizon_client_core::potions::all_effects()
            .map(|def| horizon_client_core::potions::namespaced(def.id)),
        |id| horizon_client_core::potions::effect(id).map(|def| def.index),
    )
    .map_err(|errors| errors.join("\n"))?;
    for def in horizon_client_core::potions::mod_effects() {
        if let Some(owner) = def.owner
            && let Some(key) = mod_api::__private::effect_key_by_index(def.index)
        {
            mod_api::__private::set_effect_owner(key, owner);
        }
    }
    // Borrow the large block and state tables without building their JSON trees.
    // A map keeps the last occurrence of a repeated key, as the full JSON read did.
    let registry: serde_json::Value = {
        let path = overlay.root.prepared().join("block-behaviours.json");
        let bytes = horizon_world::json_file::read_bytes(&path)?;
        let fields: BTreeMap<String, &serde_json::value::RawValue> =
            horizon_world::json_file::parse(&path, &bytes)?;
        let raw = fields.get("fluids").ok_or("missing fluid registry")?;
        horizon_world::json_file::parse(&path, raw.get().as_bytes())?
    };
    let fluids = registry.as_array().ok_or("missing fluid registry")?;
    let mut fluids = fluids
        .iter()
        .map(|value| value.as_str().ok_or("invalid fluid registry entry"))
        .collect::<Result<Vec<_>, _>>()?;
    fluids.extend(world_fluids.iter().map(String::as_str));
    mod_api::__private::resolve_fluids(
        &fluids,
        &horizon_world::fluid::FluidKind::ALL.map(|kind| kind.name()),
    )
    .map_err(|errors| {
        errors
            .into_iter()
            .map(|error| error.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    register_entity_types(&overlay.mods);
    register_menu_types(&overlay.mods)?;
    register_iterated_registries(overlay.root.prepared())?;
    horizon_client::mod_content::set_fluid_looks(&overlay.mods);
    Ok(overlay.root)
}

/// Publish the built-in registry orders mods iterate. The report already
/// includes the types and menus the content overlay registered, in registration
/// order (`BuiltInRegistries` protocol ids).
pub(in crate::game) fn register_iterated_registries(
    root: &std::path::Path,
) -> horizon_client::Result<()> {
    use horizon_protocol::registry::Builtin;
    let path = Builtin::require(root)?;
    let builtin = Builtin::load(&path)?;
    if let Some(ids) = builtin.get("minecraft:entity_type") {
        let general = mod_api::__private::general_entity_type_declarations();
        let general_ids = general
            .iter()
            .map(|decl| decl.id.as_str())
            .filter(|id| !ids.names.iter().any(|existing| existing == id));
        mod_api::__private::resolve_entity_types(
            ids.names.iter().map(String::as_str).chain(general_ids),
        )
        .map_err(|errors| errors.join("\n"))?;
    }
    if let Some(ids) = builtin.get("minecraft:game_event") {
        mod_api::__private::resolve_game_events(ids.names.iter().map(String::as_str))
            .map_err(|errors| errors.join("\n"))?;
    }
    if let Some(ids) = builtin.get("minecraft:menu") {
        mod_api::__private::resolve_menus(ids.names.iter().map(String::as_str))
            .map_err(|errors| errors.join("\n"))?;
    }
    Ok(())
}

pub(in crate::game) fn register_block_entity_types(
    root: &std::path::Path,
    mods: &[horizon_client::mod_content::ContentMod],
) -> horizon_client::Result<()> {
    use horizon_client::block_entity_types::{self, BlockEntityTypes};
    use horizon_protocol::registry::Builtin;
    let path = Builtin::require(root)?;
    let builtin = Builtin::load(&path)?;
    let names = &builtin
        .get("minecraft:block_entity_type")
        .ok_or("missing block entity type registry")?
        .names;
    let membership = mods
        .iter()
        .flat_map(|m| &m.content.block_entity_types)
        .flat_map(|kind| {
            kind.blocks
                .iter()
                .map(|block| (block.clone(), kind.id.clone()))
        })
        .collect();
    let mut types = BlockEntityTypes::new(membership, names.clone());
    let blocks = builtin.get("minecraft:block");
    for block in blocks
        .into_iter()
        .flat_map(|ids| &ids.names)
        .filter(|name| name.starts_with("minecraft:"))
    {
        if let Some(kind) = horizon_client::lan::chunks::block_entity_type(block) {
            types.template(block.clone(), block.clone(), kind.to_owned());
        }
    }
    for block in mods.iter().flat_map(|m| &m.content.blocks) {
        let own = block.menu.is_some()
            || mod_api::__private::parts_installation::block_container(&block.id).is_some();
        if own {
            types.own_container(block.id.clone());
        }
        // A copper chest template has no `block_entity_type` arm of its own
        // (its entity is the chest kind), so fall back to the stock item
        // container type: without a registered template the stock container
        // resolver cannot see what this block was templated on.
        if let Some(kind) =
            horizon_client::lan::chunks::block_entity_type(&block.template).or_else(|| {
                horizon_client::containers::BlockEntity::builtin_item_container_type(
                    &block.template,
                )
            })
        {
            types.template(block.id.clone(), block.template.clone(), kind.to_owned());
            // A template whose vanilla block holds items or bees holds them here too, so
            // a content mod's chest opens as a chest and its campfire cooks.
            if horizon_client::containers::BlockEntity::has_builtin_item_container(&block.template)
                || !own
                    && matches!(
                        kind,
                        "minecraft:lectern" | "minecraft:campfire" | "minecraft:beehive"
                    )
            {
                types.add_valid(&block.id, kind)?;
            }
        }
    }
    mod_api::__private::resolve_block_entity_types(types.names(), |id| types.key(id))
        .map_err(|errors| errors.join("\n"))?;
    let additions: Vec<(String, String)> = if let Some(current) = block_entity_types::current() {
        current
            .memberships()
            .map(|(block, kind)| (kind.to_owned(), block.to_owned()))
            .collect()
    } else {
        let keys: Vec<_> = types
            .names()
            .filter_map(mod_api::__private::block_entity_type_key)
            .collect();
        let mut additions = Vec::new();
        Game::native_block_entity_type_add_blocks(
            &RegistrationContext::new(),
            &keys,
            &mut additions,
        );
        additions
            .into_iter()
            .map(|(kind, block)| {
                Ok((
                    mod_api::__private::block_entity_type_name(kind)
                        .ok_or("unknown block entity type key")?
                        .to_owned(),
                    mod_api::__private::block_key_id(block)
                        .ok_or("unknown block key")?
                        .to_owned(),
                ))
            })
            .collect::<horizon_client::Result<_>>()?
    };
    if additions.is_empty() {
        block_entity_types::install(types)?;
        return Ok(());
    }
    // Empty registration needs no block IDs or class data; requested additions do.
    let blocks = blocks.ok_or("missing block registry")?;
    let behavior: serde_json::Value =
        horizon_world::json_file::read(&root.join("block-behaviours.json"))?;
    let classes: std::collections::BTreeMap<&str, Vec<&str>> = behavior["blocks"]
        .as_array()
        .ok_or("missing block behaviors")?
        .iter()
        .filter_map(|entry| {
            Some((
                entry["name"].as_str()?,
                entry["class"]
                    .as_array()?
                    .iter()
                    .filter_map(|v| v.as_str())
                    .collect(),
            ))
        })
        .collect();
    // Use the original valid sets for every addition; listener order cannot relax the constraint.
    let bases: std::collections::BTreeMap<String, String> = types
        .names()
        .filter_map(|kind| {
            let mut valid = types
                .memberships()
                .filter(|(_, k)| *k == kind)
                .filter_map(|(b, _)| classes.get(b));
            let first = valid.next()?;
            let rest: Vec<_> = valid.collect();
            first
                .iter()
                .find(|class| rest.iter().all(|chain| chain.contains(class)))
                .map(|class| (kind.to_owned(), (*class).to_owned()))
        })
        .collect();
    for (kind, block) in additions {
        let (kind, block) = (kind.as_str(), block.as_str());
        if blocks.id(block).is_none() {
            return Err(format!("unknown block {block}").into());
        }
        if block == block_entity_types::WATER_CAULDRON
            && let Some(owner) = types.type_for(block)
            && owner != kind
        {
            return Err(
                format!("block {block} is already owned by block entity type {owner}").into(),
            );
        }
        if let Some(base) = bases.get(kind)
            && !classes
                .get(block)
                .is_some_and(|chain| chain.contains(&base.as_str()))
        {
            return Err(format!("block {block} must inherit {base} to be valid for {kind}").into());
        }
        types.add_valid(block, kind)?;
    }
    block_entity_types::install(types)?;
    Ok(())
}

/// Manifest identity for the configuration-phase mod check.
fn announced_entry(
    id: &str,
    version: &str,
    side: mod_api::Side,
) -> horizon_protocol::mod_list::Entry {
    use horizon_protocol::mod_list;
    use mod_api::Side;
    mod_list::Entry {
        id: id.to_owned(),
        version: version.to_owned(),
        side: match side {
            Side::Both => mod_list::Side::Both,
            Side::Server => mod_list::Side::Server,
            // `Side` is open to new kinds; until the list carries one, such a mod stays local.
            _ => mod_list::Side::Client,
        },
    }
}

/// Reads the known attribute ids from `attributes.json` under `prepared`, plus
/// any code-mod attributes already declared in `mod_api`.
fn known_attribute_ids(
    prepared: &std::path::Path,
) -> horizon_client::Result<std::collections::HashSet<String>> {
    let json: serde_json::Value =
        horizon_world::json_file::read(&prepared.join("attributes.json"))?;
    let mut ids: std::collections::HashSet<String> = json["attributes"]
        .as_array()
        .ok_or("attributes.json: missing attributes array")?
        .iter()
        .filter_map(|entry| entry["id"].as_str().map(str::to_owned))
        .collect();
    for declared in mod_api::__private::attribute_declarations().iter() {
        ids.insert(declared.id.clone());
    }
    Ok(ids)
}

/// Validates every declared attribute modifier on the mods' mob effects against
/// `known_attributes`, valid operations, finite amounts, and per-effect
/// modifier id uniqueness.
fn validate_mob_effect_modifiers(
    effects: &[(&str, &horizon_mod_package::content::MobEffect)],
    known_attributes: &std::collections::HashSet<String>,
) -> horizon_client::Result<()> {
    use horizon_mod_package::content::{ATTRIBUTE_MODIFIER_OPERATIONS, namespaced_id};
    for (_, e) in effects {
        let mut seen_ids = std::collections::HashSet::new();
        for m in &e.attribute_modifiers {
            if !known_attributes.contains(&m.attribute) {
                return Err(
                    format!("mob effect {}: unknown attribute {}", e.id, m.attribute).into(),
                );
            }
            if !namespaced_id(&m.id) {
                return Err(format!(
                    "mob effect {}: invalid attribute modifier id {}",
                    e.id, m.id
                )
                .into());
            }
            if !m.amount.is_finite() {
                return Err(format!(
                    "mob effect {}: attribute modifier {} amount must be finite",
                    e.id, m.id
                )
                .into());
            }
            if !ATTRIBUTE_MODIFIER_OPERATIONS.contains(&m.operation.as_str()) {
                return Err(format!(
                    "mob effect {}: unknown attribute modifier operation {}",
                    e.id, m.operation
                )
                .into());
            }
            if !seen_ids.insert(m.id.as_str()) {
                return Err(format!(
                    "mob effect {}: duplicate attribute modifier id {}",
                    e.id, m.id
                )
                .into());
            }
        }
    }
    Ok(())
}

/// The mods' mob effects join vanilla's (`brewing::effect`), once the root
/// holding their network ids is built. The first root that declares effects
/// sets them, until restart: a pack reload after a Mods switch builds a root
/// with others. A root declaring none freezes nothing, and a game without
/// mob effects reads the same empty list either way.
fn register_mob_effects(
    prepared: &std::path::Path,
    mods: &[horizon_client::mod_content::ContentMod],
) -> horizon_client::Result<()> {
    use horizon_client::brewing::{self, Category, ModEffectModifier, ModEffectRegistration};
    use horizon_mod_package::content::EffectCategory;
    let effects = horizon_client::mod_content::mob_effects_with_owners(mods);
    if effects.is_empty() {
        return Ok(());
    }
    if effects
        .iter()
        .any(|(_, e)| !e.attribute_modifiers.is_empty())
    {
        let known = known_attribute_ids(prepared)?;
        validate_mob_effect_modifiers(&effects, &known)?;
    }
    let set = brewing::register_mod_effects_full(effects.iter().copied().map(|(owner, e)| {
        let category = match e.category {
            EffectCategory::Beneficial => Category::Beneficial,
            EffectCategory::Harmful => Category::Harmful,
            EffectCategory::Neutral => Category::Neutral,
        };
        ModEffectRegistration {
            owner: Some(owner.to_owned()),
            id: e.id.clone(),
            color: e.color,
            category,
            sort_order: e.sort_order,
            attribute_modifiers: e
                .attribute_modifiers
                .iter()
                .map(|m| ModEffectModifier {
                    attribute: m.attribute.clone(),
                    id: m.id.clone(),
                    amount: m.amount,
                    operation: m.operation.clone(),
                })
                .collect(),
        }
    }));
    if !set
        && brewing::mod_effects()
            .iter()
            .map(|e| e.id)
            .ne(effects.iter().map(|(_, e)| e.id.as_str()))
    {
        log::warn!("Horizon: the mods' mob effects changed; restart the game to use them");
    }
    Ok(())
}

/// The mods' potions, set once from the startup root as their mob effects are,
/// after them: a potion gives vanilla's effects or a mod's.
fn register_potions(
    mods: &[horizon_client::mod_content::ContentMod],
) -> horizon_client::Result<()> {
    use horizon_client::brewing::{self, ModPotionRegistration};
    let potions = horizon_client::mod_content::potions(mods);
    if potions.is_empty() {
        return Ok(());
    }
    for potion in &potions {
        if let Some(e) = potion
            .effects
            .iter()
            .find(|e| brewing::effect(&e.id).is_none())
        {
            return Err(format!("{}: unknown mob effect {:?}", potion.id, e.id).into());
        }
    }
    let set = brewing::register_mod_potions(potions.iter().map(|p| {
        ModPotionRegistration {
            id: p.id.clone(),
            name: p.name.clone(),
            effects: p
                .effects
                .iter()
                .map(|e| (e.id.clone(), e.duration, i32::from(e.amplifier)))
                .collect(),
        }
    }));
    if !set
        && brewing::mod_potions()
            .iter()
            .map(|p| p.id)
            .ne(potions.iter().map(|p| p.id.as_str()))
    {
        log::warn!("Horizon: the mods' potions changed; restart the game to use them");
    }
    Ok(())
}

/// the mods' entity types' templates, which the tracker reads their settings
/// from, and their thrown types, as their mob effects: set once, from the
/// startup root. Living types are mobs, loaded with vanilla's from the
/// content root's `entity-types.json`.
fn register_entity_types(mods: &[horizon_client::mod_content::ContentMod]) {
    use horizon_client::{lan::tracking, projectiles};
    let mut types = horizon_client::mod_content::entity_types(mods);
    let templates = types.iter().map(|t| (t.id.clone(), t.template.clone()));
    let templates_set = tracking::register_templates(templates);
    let templates_changed = !templates_set
        && tracking::templates()
            .iter()
            .copied()
            .ne(types.iter().map(|t| (t.id.as_str(), t.template.as_str())));
    types.retain(|t| t.item.is_some());
    let set = projectiles::register_thrown_types(
        types
            .iter()
            .filter_map(|t| Some((t.id.clone(), t.item.clone()?, t.damage))),
    );
    let thrown_changed = !set
        && projectiles::thrown_types()
            .iter()
            .map(|t| t.id)
            .ne(types.iter().map(|t| t.id.as_str()));
    if templates_changed || thrown_changed {
        log::warn!("Horizon: the mods' entity types changed; restart the game to use them");
    }
}

/// the mods' menu types, as their entity types: set once, from the startup
/// root.
fn register_menu_types(
    mods: &[horizon_client::mod_content::ContentMod],
) -> horizon_client::Result<()> {
    use horizon_client::containers;
    let menus = horizon_client::mod_content::menu_types(mods);
    menu_books::validate_registered(&menus)?;
    let set = containers::register_mod_menu_types(menus.iter().map(|m| {
        let results = m.results.iter().map(|&r| usize::from(r)).collect();
        let inputs = m.inputs.iter().map(|&i| usize::from(i)).collect();
        let crafting = m.crafting.map(|c| containers::ModCrafting {
            grid: c.grid.into(),
            size: c.size.into(),
            result: c.result.into(),
        });
        let links = m.links.map(|l| containers::ModLinks {
            from: l.from.into(),
            count: l.count.into(),
        });
        containers::ModMenuType {
            id: Box::leak(m.id.clone().into_boxed_str()),
            slots: m.slots.into(),
            data_slots: m.data_slots.into(),
            results,
            inputs,
            crafting,
            links,
            player_equipment: m.player_equipment,
        }
    }));
    if !set
        && containers::mod_menu_types()
            .iter()
            .map(|m| m.id)
            .ne(menus.iter().map(|m| m.id.as_str()))
    {
        log::warn!("Horizon: the mods' menu types changed; restart the game to use them");
    }
    containers::register_mod_block_menus(horizon_client::mod_content::block_menus(mods));
    Ok(())
}

/// The block states native mods add to vanilla POI types (`native_extend_poi_types`),
/// resolved against `registry` once its block definitions are published and before any
/// world's POI tables are built; collected again when the resources reload. Each refusal
/// is logged once.
pub(super) fn extend_poi_types(registry: &horizon_world::registry::BlockRegistry) {
    let (additions, refusals) = collect_poi_extensions(registry);
    for refusal in refusals
        .into_iter()
        .chain(horizon_world::poi::extend(additions))
    {
        log::warn!("Horizon: POI type extension refused: {refusal}");
    }
}

/// Ask the mods, then turn each predicate into the complete states of `registry` it
/// selects, in registration order. A tag predicate is refused here: additions name blocks.
pub(in crate::game) fn collect_poi_extensions(
    registry: &horizon_world::registry::BlockRegistry,
) -> (Vec<horizon_world::poi::PoiExtension>, Vec<String>) {
    let Some(metadata) = mod_api::__private::block_definitions() else {
        return (Vec::new(), Vec::new());
    };
    let mut extensions = mod_api::PoiTypeExtensionRegistry::new(metadata.as_ref());
    Game::native_extend_poi_types(&RegistrationContext::new(), &mut extensions);
    let mut additions = Vec::new();
    let mut refusals = Vec::new();
    for (poi, predicate) in extensions.into_entries() {
        let record = mod_api::StatePredicateRecord::from(&predicate);
        let block = match record.target {
            mod_api::StatePredicateTarget::Block(block) => block,
            mod_api::StatePredicateTarget::Tag(_) => {
                refusals.push(format!(
                    "{poi} asked for a block tag's states; an addition names a block"
                ));
                continue;
            }
        };
        // The predicate was built on this metadata, so its block is known.
        let Ok(name) = mod_api::BlockMetadata::name(metadata.as_ref(), block) else {
            continue;
        };
        for index in 0..registry.len() {
            let state = registry
                .state(horizon_world::registry::BlockStateId(index as u32))
                .expect("registry index is in bounds");
            if state.name == name
                && record.constraints.iter().all(|constraint| {
                    state.properties.get(constraint.name.as_str()) == Some(&constraint.value)
                })
            {
                additions.push(horizon_world::poi::PoiExtension {
                    state: state.clone(),
                    poi: poi.to_string(),
                });
            }
        }
    }
    (additions, refusals)
}

/// The fluid contents native mods give their cauldron blocks
/// (`native_register_cauldron_fluid_content`), resolved against `registry` once its block
/// definitions are published, in one table with vanilla's water and lava, which the fluid
/// capability reads; collected again when the resources reload. Each refusal is logged once.
pub(super) fn register_cauldron_fluid_contents(registry: &horizon_world::registry::BlockRegistry) {
    let (contents, refusals) = collect_cauldron_fluid_contents(registry);
    for refusal in refusals {
        log::warn!("Horizon: cauldron fluid content refused: {refusal}");
    }
    crate::game::machines::cauldron_contents::install(contents);
}

/// Ask the mods, then resolve each registration against `registry` into the table after
/// vanilla's contents, in registration order: a block or fluid already in the table, an
/// unknown block or fluid, a level property the block lacks or that isn't an integer, and a
/// total of 0 or one the levels don't divide evenly are refused, with their reasons.
pub(in crate::game) fn collect_cauldron_fluid_contents(
    registry: &horizon_world::registry::BlockRegistry,
) -> (
    crate::game::machines::cauldron_contents::CauldronContents,
    Vec<String>,
) {
    use crate::game::machines::cauldron_contents::{CauldronContent, CauldronContents};
    let mut registrations = mod_api::CauldronFluidContentRegistry::default();
    Game::native_register_cauldron_fluid_content(&RegistrationContext::new(), &mut registrations);
    let mut contents = CauldronContents::vanilla();
    let mut refusals = Vec::new();
    for registration in registrations.into_entries() {
        let resolved = match (
            mod_api::__private::block_key_id(registration.block),
            mod_api::__private::fluid_id(registration.fluid),
        ) {
            (None, _) => Err("an unknown block was given a cauldron fluid content".to_owned()),
            (Some(block), None) => Err(format!("{block} was given an unknown fluid")),
            (Some(block), Some(fluid)) => CauldronContent::resolve(
                registry,
                block,
                fluid,
                registration.total,
                registration.level.as_deref(),
            ),
        };
        if let Err(refusal) = resolved.and_then(|content| contents.add(content)) {
            refusals.push(refusal);
        }
    }
    (contents, refusals)
}

/// Registered callbacks indexed directly by the slots resolved in enchantment content.
pub(in crate::game) static ENCHANTMENT_DAMAGE_EFFECTS: std::sync::OnceLock<
    Vec<std::sync::Arc<dyn mod_api::EnchantmentDamageEffect>>,
> = std::sync::OnceLock::new();

pub(super) fn register_enchantment_damage_effects() {
    let mut effects = mod_api::EnchantmentDamageRegistry::default();
    Game::native_register_enchantment_damage_effects(
        &mod_api::RegistrationContext::new(),
        &mut effects,
    );
    let (ids, callbacks): (Vec<_>, Vec<_>) = effects
        .into_entries()
        .into_iter()
        .map(|(id, effect)| (id.to_string(), effect))
        .unzip();
    horizon_items::enchant::register_damage_effects(ids);
    assert!(
        ENCHANTMENT_DAMAGE_EFFECTS.set(callbacks).is_ok(),
        "damage effects already registered"
    );
}

// Included in modding/mods/mod.rs to preserve its existing module scope.

/// The embedded inventory, formatted for the crash report.
fn native_mods_detail(built: &[mod_api::__private::native::BuiltMod]) -> Option<String> {
    let list = built
        .iter()
        .map(|m| format!("{} {}", m.id, m.version))
        .collect::<Vec<_>>()
        .join(", ");
    (!list.is_empty()).then_some(list)
}

/// Whether a content mod's files can switch with a world open (`mod_content::live_switch`);
/// `None` when its content can't be read.
type Verdict = Option<std::result::Result<(), &'static str>>;

/// Each mod's [`Verdict`] by its path and modification time. Reading a mod's content walks and
/// checks every file (seconds for a large pack), and a start read each mod three times: the
/// content root, then the window's and the server thread's `start_mods`.
/// shortcut: a file edited inside an unpacked mod folder keeps the folder's time; `--dev-mod`
/// folders are never remembered, a player's are replaced whole by the launcher.
static VERDICTS: std::sync::Mutex<
    std::collections::BTreeMap<(PathBuf, std::time::SystemTime), Verdict>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

fn verdict_key(path: &std::path::Path) -> Option<(PathBuf, std::time::SystemTime)> {
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    Some((path.to_owned(), modified))
}

/// Remembers the verdict of `content`, read from `path` as [`horizon_mod_package::Content::read`] does.
fn remember_verdict(path: &std::path::Path, content: &horizon_mod_package::Content) {
    if let Some(key) = verdict_key(path) {
        let verdict = Some(horizon_client::mod_content::live_switch(content));
        VERDICTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, verdict);
    }
}

/// The mod at `path`'s [`Verdict`], read once per version of it (never remembered for `dev`).
fn verdict(path: &std::path::Path, manifest: &horizon_mod_package::Manifest, dev: bool) -> Verdict {
    let key = if dev { None } else { verdict_key(path) };
    if let Some(key) = &key
        && let Some(verdict) = VERDICTS.lock().unwrap_or_else(|e| e.into_inner()).get(key)
    {
        return *verdict;
    }
    let verdict = horizon_mod_package::Content::read(path, manifest)
        .ok()
        .map(|content| horizon_client::mod_content::live_switch(&content));
    if let Some(key) = key {
        VERDICTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, verdict);
    }
    verdict
}

/// Notes a content mod's id, and whether its files can switch with a world
/// open (`mod_content::live_switch`).
fn live_switch_of(
    path: &std::path::Path,
    package: &horizon_mod_package::Package,
    dev: bool,
    content_ids: &mut std::collections::BTreeSet<String>,
    live_ids: &mut std::collections::BTreeSet<String>,
) {
    if package.is_native() || package.manifest.wasm.is_some() {
        return;
    }
    let id = &package.manifest.id;
    content_ids.insert(id.clone());
    match verdict(path, &package.manifest, dev) {
        // Jar layers can declare worldgen that Content.files does not list.
        Some(Ok(())) if package.manifest.jar.is_empty() => {
            live_ids.insert(id.clone());
        }
        Some(Err(why)) => log::debug!("Horizon: mod {id} switches on a restart: {why}"),
        _ => {}
    }
}

/// The built-in version of a mod replaces its package row. Keep warnings for
/// that id, including dependency notices already added before a page refresh.
pub(super) fn list_package_info(
    info: &mut BTreeMap<String, mod_list::ModInfo>,
    manifest: &horizon_mod_package::Manifest,
    icon: Option<&horizon_mod_package::icon::Icon>,
) {
    let id = &manifest.id;
    let mut row = mod_list::ModInfo::of(manifest, icon);
    row.warnings = match info.get_mut(id) {
        Some(previous) => std::mem::take(&mut previous.warnings),
        None => mod_api::__private::registration_warnings(id)
            .into_iter()
            .map(|w| (w.key().to_owned(), w.args().to_vec()))
            .collect(),
    };
    info.insert(id.clone(), row);
}

/// Lists the native mods installed in `dir` but not compiled into this executable, each with a
/// row saying so.
pub(super) fn not_built(
    dir: &std::path::Path,
    built: &[mod_api::__private::native::BuiltMod],
    mods: &mut mod_list::ModList,
) {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    paths.retain(|p| p.extension().is_some_and(|e| e == "hmod"));
    paths.sort();
    for path in paths {
        let Ok(package) = horizon_mod_package::Package::read(&path) else {
            continue;
        };
        let m = &package.manifest;
        let listed = mods.installed.iter().any(|row| row.id == m.id);
        if package.is_native() && !listed && !built.iter().any(|b| b.id == m.id) {
            mods.info.insert(
                m.id.clone(),
                mod_list::ModInfo::of(m, package.icon.as_ref()),
            );
            mods.installed.push(Installed {
                id: m.id.clone(),
                title: format!("{} {}", m.name, m.version),
                description: m.description.clone(),
                problem: Some(mod_list::NOT_BUILT.to_owned()),
                dev: false,
                native: None,
            });
        }
    }
}

pub(super) struct PreparedLoopContext {
    game: Arc<horizon_world::native_load_context::LoopContext>,
    audio: Option<horizon_world::native_load_context::LoopContext>,
    particles: Option<horizon_world::native_load_context::LoopContext>,
    /// A server's context for the features it generates (`alter_ground`).
    worldgen: Option<horizon_world::native_load_context::WorldgenContext>,
}

impl Game<'_> {
    /// Observe the platform phase at construction, after bootstrapping the real test runtime.
    pub(super) fn mod_phase_for_construction() -> mod_api::__private::ModPhase {
        #[cfg(test)]
        Self::initialize_mod_runtime_for_tests();
        mod_api::__private::current_phase()
    }

    #[cfg(test)]
    pub(super) fn initialize_mod_runtime_for_tests() {
        static INITIALIZED: std::sync::Once = std::sync::Once::new();
        INITIALIZED.call_once(|| {
            super::api_values::install_test_platform();
            mod_platform::__private::initialize()
                .expect("engine test runtime initializes before mod dispatch");
        });
    }

    /// Publish the initial generation's captured settings to its loop readers.
    /// An integrated server has a distinct origin and captures its own inputs.
    pub(super) fn refresh_loop_context(&mut self) -> horizon_client::Result<()> {
        let role = self.options.execution_role;
        let load = self.res.core.item_data.context();
        let context = if load.origin() == role.data_load_origin() {
            self.loop_context_readers(load.captured_loop_context(role.loop_side()))
        } else {
            self.prepare_loop_context(&self.options.resources)?
        };
        self.install_loop_context(context);
        Ok(())
    }

    pub(super) fn prepare_loop_context(
        &self,
        resources: &std::path::Path,
    ) -> horizon_client::Result<PreparedLoopContext> {
        let side = self.options.execution_role.loop_side();
        let inventory = horizon_mod_package::enabled::EnabledMods::read(resources)?;
        let ids: Vec<_> = if self.is_logical_server() {
            inventory.server_ids().collect()
        } else {
            inventory.client_ids().collect()
        };
        let item_data = self.res.core.item_data.context();
        Ok(self.loop_context_readers(item_data.loop_context(side, ids.iter().copied())))
    }

    fn loop_context_readers(
        &self,
        context: horizon_world::native_load_context::LoopContext,
    ) -> PreparedLoopContext {
        let game = Arc::new(context.with_attributes(Arc::clone(&self.motion.attributes)));
        let audio = self
            .options
            .execution_role
            .is_client()
            .then(|| game.as_ref().clone());
        let particles = audio.clone();
        let worldgen = self.is_logical_server().then(|| game.worldgen_context());
        PreparedLoopContext {
            game,
            audio,
            particles,
            worldgen,
        }
    }

    pub(super) fn install_loop_context(&mut self, context: PreparedLoopContext) {
        self.protect_condition_root();
        self.loop_context = context.game;
        self.refresh_prediction_epoch();
        self.refresh_recipe_property_context();
        self.setting_overrides.borrow_mut().clear();
        if let Some(audio) = context.audio {
            self.audio.set_loop_context(audio);
        }
        if let Some(particles) = context.particles {
            self.particles.set_loop_context(particles);
        }
        if let Some(worldgen) = context.worldgen {
            horizon_world::native_worldgen_hooks::publish_context(Arc::new(worldgen));
        }
    }

    /// Lists the installed mods on the Mods page. Content mods load with the resources
    /// (`content_root`); native ones are built into the game (`native_hooks.rs`). Unsupported
    /// files get the same unreadable-file row as any other invalid package.
    pub(super) fn start_mods(&mut self) {
        let dir = Self::game_dir().join(mod_list::DIR);
        let mut paths = horizon_mod_package::find(&dir);
        paths.retain(|p| !self.mods.dev.contains(p));
        paths.extend(self.mods.dev.iter().cloned());
        let (mut content_ids, mut live_ids) = Default::default();
        let mut info = std::collections::BTreeMap::new();
        self.settings.mods.installed = paths
            .iter()
            .map(|path| {
                let file = path.file_name().unwrap_or_default().to_string_lossy();
                let package;
                let read = match self
                    .mods
                    .startup_packages
                    .as_ref()
                    .and_then(|reads| reads.get(path))
                {
                    Some(read) => read.map(Arc::as_ref),
                    None => {
                        package = horizon_mod_package::Package::read(path);
                        package.as_ref().map_err(String::as_str)
                    }
                };
                let package = match read {
                    Ok(package) => package,
                    Err(e) => {
                        return Installed {
                            id: String::new(),
                            title: file.into_owned(),
                            description: String::new(),
                            problem: Some(format!("Can't be read: {e}")),
                            dev: false,
                            native: None,
                        };
                    }
                };
                let m = &package.manifest;
                let refused = crate::entry::code_refusal(&m.id);
                live_switch_of(
                    path,
                    package,
                    self.mods.dev.contains(path),
                    &mut content_ids,
                    &mut live_ids,
                );
                list_package_info(&mut info, m, package.icon.as_ref());
                Installed {
                    id: m.id.clone(),
                    title: format!("{} {}", m.name, m.version),
                    description: m.description.clone(),
                    problem: refused.map(|why| lang::tr("horizon.mods.screen.not_loaded", &[&why])),
                    dev: self.mods.dev.contains(path),
                    native: None,
                }
            })
            .collect();
        self.settings.mods.info = info;
        (self.mods.content_ids, self.mods.live_ids) = (content_ids, live_ids);
        if self.mods.applied.is_none() {
            self.mods.applied = Some(self.settings.mods.enabled.clone());
        }
        // A mod with a native version built in says so instead, and isn't news.
        self.list_native_mods();
        self.sync_native_switches();
        let built = self.mods.native.built();
        let built_mods = native_mods_detail(built);
        if let Some(list) = built_mods {
            mod_api::content::crash::set_detail("Native Mods", list);
        }

        let native_dir = Self::game_dir().join(mod_list::NATIVE_DIR);
        not_built(&native_dir, built, &mut self.settings.mods);
        self.mods.report_refusals(&mut self.settings.mods.installed);
        self.settings
            .mods
            .apply_dependency_notices(&self.mods.load_notices.lock().unwrap());
    }
    /// The content mods the resources load with: the ones applied, which a
    /// switch that needs a restart doesn't change.
    pub(super) fn applied_mods(&self) -> std::collections::BTreeSet<String> {
        self.mods
            .applied
            .clone()
            .unwrap_or_else(|| self.settings.mods.enabled.clone())
    }
    /// The player turned content mods on or off (Options > Mods, or an
    /// install from Browse Mods): those with only assets and data apply now
    /// (docs/design/mod-hotload.md), through the resource reload and then the
    /// server's data reload (`mods_reloaded`); those that add blocks, items or
    /// worldgen wait for a restart, and the Mods page says so.
    pub(super) fn switch_mods(&mut self) {
        let Some(applied) = self.mods.applied.clone() else {
            return;
        };
        let wanted = self.settings.mods.enabled.clone();
        if applied == wanted {
            return;
        }
        // Native mods' `mod.<id>` lines follow the player's choice as they are
        // (`sync_native_switches`); a content mod with blocks, items or
        // worldgen keeps the state it loaded with until a restart.
        let content = &self.mods.content_ids;
        let mut next = wanted.clone();

        let mut waiting = Vec::new();
        for id in applied.symmetric_difference(&wanted) {
            if !content.contains(id) || self.mods.live_ids.contains(id) {
                continue;
            }
            log::info!("Horizon: mod {id} needs a restart to switch");
            waiting.push(id.clone());
            if applied.contains(id) {
                next.insert(id.clone());
            } else {
                next.remove(id);
            }
        }
        self.ui.options.mods_note = (!waiting.is_empty())
            .then(|| lang::tr("horizon.mods.switch.restart", &[&waiting.join(", ")]));
        let changed = applied
            .symmetric_difference(&next)
            .any(|id| content.contains(id));
        if !changed {
            self.mods.applied = Some(next);
            return;
        }
        log::info!(
            "Horizon: content mods switched live: {:?} -> {:?}",
            applied,
            next
        );
        self.mods.applied = Some(next);
        self.mods.live = Some(std::time::Instant::now());
        self.reload_packs();
    }
    /// A live switch's resources applied: the server reloads its data packs
    /// from the new root, as `/reload` does (recipes, tags, loot tables,
    /// advancements, functions), and sends them to its players.
    pub(super) fn mods_reloaded(&mut self, applied: bool) {
        let Some(started) = self.mods.live.take() else {
            return;
        };
        let resources_ms = started.elapsed().as_millis();
        if !applied {
            return;
        }
        let root = self.options.resources.clone();
        let root_feature_flags = self.mods.root_feature_flags.clone();
        let data_source = self.pack.data_source.clone();
        let data_changes = self.pack.data_changes.clone();
        let additional_data = self.pack.additional_data.clone();
        let enabled = self.applied_mods();
        let selected = self.mods.selected.clone();
        let refused = self.mods.refused.clone();
        let reload = move |g: &mut Game<'_>| {
            let at = std::time::Instant::now();
            g.options.resources = root;
            g.mods.root_feature_flags = root_feature_flags;
            g.pack.data_source = data_source;
            g.pack.data_changes = data_changes;
            g.pack.additional_data = additional_data;
            g.settings.mods.enabled = enabled.clone();
            g.mods.applied = Some(enabled);
            g.mods.selected = selected;
            g.mods.startup_packages = None;
            g.mods.refused = refused;
            g.mods.data_switched = true;
            if g.world_root.as_os_str().is_empty() {
                return;
            }
            if let Err(error) = g.reload_datapacks(true, &g.level.enabled_features.clone()) {
                log::warn!("Horizon: content mods data reload failed: {error}");
                return;
            }
            log::info!(
                "Horizon: content mods switched live: server data reloaded in {} ms",
                at.elapsed().as_millis()
            );
        };
        log::info!("Horizon: content mods switched live: resources reloaded in {resources_ms} ms");
        if let Some(server) = &self.integrated {
            server.post(reload);
        } else if self.remote.is_none() {
            reload(self);
        }
    }
    /// Apply the player's switches at the canonical native and wasm dispatch boundary.
    pub(super) fn sync_native_switches(&mut self) {
        let disabled = self.settings.mods.effective_disabled(&self.mods.native);
        let peeked = self.chat_peeked();
        for owner in &disabled {
            self.dynamic_textures.release_owner(owner);
        }
        self.gui
            .atlas
            .dynamic_sprites
            .retain(|name, _| self.dynamic_textures.lookup(name).is_some());
        self.instance_groups.borrow_mut().retire_disabled(&disabled);
        self.toast_holds.retire_disabled(&disabled);
        self.prepared_world_texts
            .borrow_mut()
            .retire_disabled(&disabled);
        self.audio.stop_disabled_mod_streams(&disabled);
        self.close_udp_sockets_of_disabled(&disabled);
        self.native_lifecycle.websocket.retire_disabled(&disabled);
        self.mods.apply_code_switches(&disabled);
        // The last peeking mod was switched off: back to the newest line.
        if peeked && !self.chat_focused() {
            self.ui.chat.reset_scroll();
        }
    }
}

/// Mob types loaded from a scratch root whose `entity-types.json` has a
/// zombie, a skeleton, a drowned, a villager, a wandering trader, a wolf, a
/// cat and a parrot, and the rows a content root writes for a mod's types
/// (`mod_content`): `ruby:ghoul` (a zombie with 40 health), `ruby:archer` (a
/// skeleton with 30 health), `ruby:kelpie` (a drowned with 26 health),
/// `ruby:settler` (a villager as it is), `ruby:merchant` (a wandering trader),
/// the tameable `ruby:hound`, `ruby:tabby` and `ruby:macaw` (a wolf, a cat and
/// a parrot) and `ruby:bolt` (a thrown snowball, not a mob).
#[cfg(test)]
pub(super) fn living_mod_types()
-> std::collections::HashMap<String, std::sync::Arc<horizon_client::mobs::MobType>> {
    let zombie =
        r#""width":0.6,"height":1.95,"eye_height":1.74,"category":"monster","fire_immune":false"#;
    let skeleton =
        r#""width":0.6,"height":1.99,"eye_height":1.74,"category":"monster","fire_immune":false"#;
    let drowned =
        r#""width":0.6,"height":1.95,"eye_height":1.74,"category":"monster","fire_immune":false"#;
    let villager =
        r#""width":0.6,"height":1.95,"eye_height":1.62,"category":"misc","fire_immune":false"#;
    let trader =
        r#""width":0.6,"height":1.95,"eye_height":1.62,"category":"creature","fire_immune":false"#;
    let wolf =
        r#""width":0.6,"height":0.85,"eye_height":0.68,"category":"creature","fire_immune":false"#;
    let cat =
        r#""width":0.6,"height":0.7,"eye_height":0.35,"category":"creature","fire_immune":false"#;
    let parrot =
        r#""width":0.5,"height":0.9,"eye_height":0.54,"category":"creature","fire_immune":false"#;
    let table = format!(
        r#"{{"minecraft:zombie":{{{zombie},"attributes":{{"minecraft:max_health":20.0,"minecraft:movement_speed":0.23000000417232513}}}},
        "minecraft:skeleton":{{{skeleton},"attributes":{{"minecraft:max_health":20.0,"minecraft:movement_speed":0.25}}}},
        "minecraft:drowned":{{{drowned},"attributes":{{"minecraft:max_health":20.0,"minecraft:movement_speed":0.23000000417232513}}}},
        "minecraft:villager":{{{villager},"attributes":{{"minecraft:max_health":20.0,"minecraft:movement_speed":0.5}}}},
        "minecraft:wandering_trader":{{{trader},"attributes":{{"minecraft:max_health":20.0,"minecraft:movement_speed":0.7}}}},
        "minecraft:wolf":{{{wolf},"attributes":{{"minecraft:max_health":8.0,"minecraft:movement_speed":0.30000001192092896}}}},
        "minecraft:cat":{{{cat},"attributes":{{"minecraft:max_health":10.0,"minecraft:movement_speed":0.30000001192092896}}}},
        "minecraft:parrot":{{{parrot},"attributes":{{"minecraft:max_health":6.0,"minecraft:movement_speed":0.20000000298023224}}}},
        "minecraft:snowball":{{"width":0.25,"height":0.25,"eye_height":0.0,"category":"misc","fire_immune":false}},
        "ruby:ghoul":{{{zombie},"attributes":{{"minecraft:max_health":40.0,"minecraft:movement_speed":0.23000000417232513}},"template":"minecraft:zombie"}},
        "ruby:archer":{{{skeleton},"attributes":{{"minecraft:max_health":30.0,"minecraft:movement_speed":0.25}},"template":"minecraft:skeleton"}},
        "ruby:kelpie":{{{drowned},"attributes":{{"minecraft:max_health":26.0,"minecraft:movement_speed":0.23000000417232513}},"template":"minecraft:drowned"}},
        "ruby:settler":{{{villager},"attributes":{{"minecraft:max_health":20.0,"minecraft:movement_speed":0.5}},"template":"minecraft:villager"}},
        "ruby:merchant":{{{trader},"attributes":{{"minecraft:max_health":20.0,"minecraft:movement_speed":0.7}},"template":"minecraft:wandering_trader"}},
        "ruby:hound":{{{wolf},"attributes":{{"minecraft:max_health":8.0,"minecraft:movement_speed":0.30000001192092896}},"template":"minecraft:wolf"}},
        "ruby:tabby":{{{cat},"attributes":{{"minecraft:max_health":10.0,"minecraft:movement_speed":0.30000001192092896}},"template":"minecraft:cat"}},
        "ruby:macaw":{{{parrot},"attributes":{{"minecraft:max_health":6.0,"minecraft:movement_speed":0.20000000298023224}},"template":"minecraft:parrot"}},
        "ruby:bolt":{{"width":0.25,"height":0.25,"eye_height":0.0,"category":"misc","fire_immune":false,"template":"minecraft:snowball"}}}}"#
    );
    // A folder per call: tests run in parallel in one process, and each removes its own.
    static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "horizon-living-mod-types-{}-{call}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("entity-types.json"), table).unwrap();
    // No attribute catalog: the rows' values stay as written.
    let attributes = &horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
        "data_version": horizon_world::DATA_VERSION,
        "attributes": [],
        "entities": {},
    }))
    .unwrap();
    let types = horizon_client::mobs::MobTypes::load_for_server(&root, attributes).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    types
        .types
        .into_iter()
        .map(|(id, t)| (id, std::sync::Arc::new(t)))
        .collect()
}

#[cfg(test)]
mod concurrent_content_tests;
#[cfg(test)]
mod particle_registry_reload_tests;
#[cfg(test)]
mod server_side_tests;
#[cfg(test)]
mod tests;
