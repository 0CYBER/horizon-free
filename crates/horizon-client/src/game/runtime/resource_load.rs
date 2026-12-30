//! The startup's resource load: the stages the loading screen shows, the
//! scoped threads each step runs on, and the core, gameplay and pack tables
//! read from the prepared resources.
use super::*;
use std::borrow::Cow;

#[cfg(test)]
#[path = "incoming_tests/resource_load_scope.rs"]
mod scope_tests;

#[cfg(test)]
pub(super) fn test_server_setup(root: &std::path::Path) -> (Loaded, Settings, Options) {
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.to_path_buf()),
        Vec::new(),
        None,
        root,
        &settings,
        Instant::now(),
        false,
        execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.to_path_buf();
    (loaded, settings, options)
}

// Keep the loaded resources in the test's scope. Game borrows them for its lifetime.
#[cfg(test)]
macro_rules! integrated_test_game {
    ($game:ident, $root:ident, $dir:expr $(, $name:literal)? $(,)?) => {
        let (loaded, settings, mut options) =
            $crate::game::resource_load::test_server_setup(&$root);
        options.game_dir = Some($dir);
        $(options.player_name = Some($name.into());)?
        options.execution_role = $crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut $game = $crate::game::Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            $crate::game::Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                $root.clone(),
            )),
            None,
        )
        .unwrap();
    };
}
#[cfg(test)]
pub(super) use integrated_test_game;

pub(super) const STAGE_LINES: [&str; 10] = [
    "Loading menu",
    "Loading assets",
    "Loading block facts",
    "Loading biomes",
    "Loading pack tables",
    "Loading collision",
    "Loading items",
    "Loading recipes",
    "Loading world resources",
    "World resources ready",
];

/// The background loader's checkpoint, read by the loading screen each frame.
#[derive(Clone)]
pub(super) struct Progress {
    pub(super) value: Arc<AtomicU32>,
    pub(super) lines: &'static [&'static str],
}
impl Progress {
    pub(super) fn new() -> Self {
        Self::with(&STAGE_LINES)
    }
    pub(super) fn with(lines: &'static [&'static str]) -> Self {
        Self {
            value: Arc::new(AtomicU32::new(0)),
            lines,
        }
    }
    pub(super) fn set(&self, stage: u32) {
        self.value.store(stage, Ordering::Relaxed);
    }
    pub(super) fn fraction(&self) -> f32 {
        self.value.load(Ordering::Relaxed) as f32 / (self.lines.len() - 1) as f32
    }
    pub(super) fn line(&self) -> &'static str {
        self.lines[(self.value.load(Ordering::Relaxed) as usize).min(self.lines.len() - 1)]
    }
    /// The checkpoint once: its stage, line and fraction all describe one value.
    pub(super) fn checkpoint(&self) -> (u32, &'static str, f32) {
        let value = self.value.load(Ordering::Relaxed);
        (
            value,
            self.lines[(value as usize).min(self.lines.len() - 1)],
            value as f32 / (self.lines.len() - 1) as f32,
        )
    }
}

/// Harness and dedicated runs keep the fully-synchronous startup so their
/// output stays byte-identical; only an ordinary launch shows the window first.
pub(super) fn synchronous_startup(options: &Options) -> bool {
    // A headless game has no window for the loading screen.
    options.headless
        || options.frames.is_some()
        || options.world_frames.is_some()
        || options.benchmark.is_some()
        || options.control.is_some()
        || !options.execution_role.is_client()
        || std::env::var_os("HORIZON_SCREEN_BUILD_FIXTURE").is_some()
        || std::env::var_os("HORIZON_DISPENSE_FIXTURE").is_some()
        || std::env::var_os("HORIZON_SCULK_FIXTURE").is_some()
        || std::env::var_os("HORIZON_HOT_PATHS").is_some()
        || std::env::var_os("HORIZON_COMMAND_SCRIPT").is_some()
        || std::env::var_os("HORIZON_NET_REPORT").is_some()
}

/// Whether this run owns the player's device-loss marker (`gfx::safe_start`): a visible client
/// window an ordinary launch started. Scripted, offscreen, server and split-screen guest runs
/// sharing the folder neither write it nor take it.
pub(super) fn owns_device_loss_marker(options: &Options) -> bool {
    !options.offscreen && !options.split_guest && !synchronous_startup(options)
}

/// The world a launch opens at once, whose generator data can load with the game's: a
/// client's `--world` or `--quickPlaySingleplayer`, as its folder under `saves`, and a
/// dedicated server's level, as its full path.
pub(super) fn launch_world(options: &Options) -> Option<Cow<'_, str>> {
    if options.execution_role.is_dedicated_server() {
        return dedicated::setup_world_dir()
            .and_then(|dir| dir.into_os_string().into_string().ok().map(Cow::Owned));
    }
    (options.execution_role.is_client() && options.server.is_none() && !options.test_terrain)
        .then_some(options.world.as_deref().map(Cow::Borrowed))
        .flatten()
}

/// A scoped thread with a name, for one step of the resource load.
///
/// Named because the heap census and the startup trace both fall back to the
/// OS thread name: unnamed, every loader's retained memory and every span it
/// ran landed in one `unnamed thread` bucket. That bucket was 330 MiB of a
/// playing game's resident set -- the largest of all of them -- with nothing
/// to say which loader held it, and 13 of the trace's 17 lanes were
/// indistinguishable.
pub(super) fn named_scope<'scope, T: Send + 'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    name: &str,
    f: impl FnOnce() -> T + Send + 'scope,
) -> std::thread::ScopedJoinHandle<'scope, T> {
    #[cfg(test)]
    let inherited = mod_api::testing::inherit_mods(move |_: &()| f());
    #[cfg(test)]
    let f = move || inherited(&());
    // Per-seat state (the LabPBR maps flag) is read on these threads too.
    let seat = horizon_hooks::seat();
    let f = move || {
        horizon_hooks::engine::set_seat(seat);
        f()
    };
    horizon_guest_stack::builder()
        // Linux keeps 15 bytes of a thread name: a short prefix keeps them apart
        // ("horizon-load-core" and "horizon-load-collision" would both read
        // "horizon-load-co").
        .name(format!("load-{name}"))
        .spawn_scoped(scope, f)
        // `Scope::spawn`, which this replaces, panics when the OS refuses a
        // thread. Keeping that: a resource load cannot go on without it.
        .expect("resource loader thread")
}

/// A step of the resource load: on its own scoped thread, or, when the
/// settings allow a single worker, run where it is joined.
pub(super) enum Step<'scope, T> {
    Thread(std::thread::ScopedJoinHandle<'scope, T>),
    Later(Box<dyn FnOnce() -> T + Send + 'scope>),
}
impl<'scope, T: Send + 'scope> Step<'scope, T> {
    /// `name` names the thread when one is spawned ([`named_scope`]).
    pub(super) fn spawn(
        scope: &'scope std::thread::Scope<'scope, '_>,
        parallel: bool,
        name: &str,
        f: impl FnOnce() -> T + Send + 'scope,
    ) -> Self {
        if parallel {
            Self::Thread(named_scope(scope, name, f))
        } else {
            Self::Later(Box::new(f))
        }
    }
    pub(super) fn join(self) -> T {
        match self {
            Self::Thread(handle) => handle.join().unwrap(),
            Self::Later(f) => f(),
        }
    }
}

/// The world bundle's core tables from one resource root, before
/// `load_resources` binds them into the pack tables and `WorldCore`.
pub(super) struct CoreTables {
    pub(super) item_data: Arc<horizon_world::item_defaults::ItemData>,
    pub(super) entity_models: Option<Arc<horizon_client::mobs::EntityModelDocument>>,
    pub(super) item_defaults: Arc<horizon_world::item_defaults::ItemDefaults>,
    pub(super) assets: Assets,
    pub(super) render: RenderAssets,
    pub(super) item_renderer: horizon_client::item_render::ItemRenderer,
    pub(super) visibility: horizon_world::block_render::FaceVisibility,
    pub(super) gameplay: GameplayTables,
    pub(super) biomes: Arc<Biomes>,
    pub(super) environment: Environment,
    pub(super) collision: Arc<BlockCollisionRegistry<'static>>,
}
pub(super) type BehaviourSources = (
    serde_json::Value,
    Vec<horizon_client::blocks::GameplayProjection>,
);
/// The block facts and the tables read from them.
pub(super) struct GameplayTables {
    /// The parsed `block-behaviours.json` and the gameplay projection, kept
    /// for `rest.behaviours` when the block facts were decoded from the
    /// sources. `None` when they came from the snapshot: the behaviours then
    /// load by themselves, from their own snapshot or the sources.
    pub(super) behaviour_sources: Option<BehaviourSources>,
    /// The stamps of the files read for `behaviour_sources` and, from
    /// [`load_core`], for the collision table, from before they were: the
    /// behaviours' snapshot is only stored if they still hold. `None` when a
    /// file had none.
    pub(super) behaviours_read: Option<horizon_world::level::data::snapshots::SourceStamps>,
    pub(super) facts: BlockFacts,
    pub(super) light: LightTables,
    pub(super) motion: MotionResources,
}

/// `occlusion.nbt`, read once: the face visibility and the light tables both
/// resolve it, and each used to decode it on its own thread.
type SharedOcclusion = std::sync::OnceLock<
    std::result::Result<horizon_world::collision::CachedCollisionRegistry<'static>, String>,
>;

fn shared_occlusion<'a>(
    root: &std::path::Path,
    registry: &'static horizon_world::registry::BlockRegistry,
    shared: &'a SharedOcclusion,
) -> std::result::Result<&'a horizon_world::collision::CachedCollisionRegistry<'static>, String> {
    shared
        .get_or_init(|| {
            startup::time("core.occlusion", || models::load_occlusion(root, registry))
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// [`CoreTables`] at `root`. Every table reads the block registry; past it,
/// the block models and sprites (then the item models, which share their
/// parsed models), the face visibility, the collisions, the biomes and the
/// environment need no block facts and load beside them. The outer error
/// fails the load; the inner one is the packs' (the registry or the block
/// models), which `load_resources` rolls back from.
pub(super) fn load_core(
    resources: &horizon_assets::resource_source::ResourceRoot,
    additional_data: &[Arc<horizon_client::datapack::DataPack>],
    load_role: mods::LoadRole,
    parallel: bool,
    progress: &Progress,
    launch_world: Option<&str>,
) -> std::result::Result<std::result::Result<CoreTables, String>, String> {
    let role = load_role.execution;
    let root = resources.prepared();
    let headless = !role.is_client();
    // The model library reads every file under `assets/` and needs no
    // block registry, so it is parsed beside `Assets::load` rather than
    // after it. It used to sit inside `reload` behind both the registry
    // read and the block facts; on a cold cache that read was most of a
    // second on the critical path, and warm it is still ~30 ms.
    // A server draws nothing and parses no models, so it skips this.
    let (assets, parsed_models, entity_models) = std::thread::scope(|scope| {
        let models = (parallel && !headless).then(|| {
            scope.spawn(|| {
                let _step = startup::step("core.models_parse");
                horizon_client::model_library::ParsedModels::load(resources.source())
            })
        });
        let entity_models = (!headless).then(|| {
            Step::spawn(scope, parallel, "entity_models", || {
                startup::time("core.entity_models", || {
                    horizon_client::mobs::EntityModelDocument::load(root).ok()
                })
            })
        });
        let assets = startup::time("core.assets", || Assets::load(root));
        let models = models.map(|m| m.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        let entity_models = entity_models.and_then(|step| step.join()).map(Arc::new);
        (assets, models, entity_models)
    });
    let assets = match assets {
        Ok(assets) => assets,
        Err(e) => return Ok(Err(e.to_string())),
    };
    progress.set(1);
    let item_data =
        Arc::new(mods::load_item_data(root, role, load_role.owning).map_err(|e| e.to_string())?);
    let registry = assets.registry;
    let occlusion = SharedOcclusion::default();
    let occlusion = &occlusion;
    let entity_models_for_render = entity_models.clone();
    let (render, gameplay, visibility, biomes, environment, collision) = std::thread::scope(
        |scope| {
            let assets = &assets;
            let item_data = &item_data;
            let render = Step::spawn(scope, parallel, "render", move || {
                // A server reads no block sprites' pixels, which only the
                // renderer draws (32 MB).
                let parsed_models = parsed_models;
                let render = startup::time("core.block_models_sprites", || {
                    if headless {
                        assets.reload_for_server(resources)
                    } else if let Some(parsed) = parsed_models {
                        assets.reload_with_models(resources, parsed)
                    } else {
                        assets.reload(resources)
                    }
                })
                .map_err(|e| e.to_string())?;
                let library = render.model_library.clone();
                let item_defaults = startup::time("core.item_defaults", || {
                    horizon_world::item_defaults::shared(root)
                })
                .map_err(|e| e.to_string())?;
                let item_renderer = startup::time("core.item_models", || {
                    if headless {
                        horizon_client::item_render::ItemRenderer::load_for_server(
                            resources, library, item_data,
                        )
                    } else if let Some(document) = entity_models_for_render.as_deref() {
                        horizon_client::item_render::ItemRenderer::load_with_library_and_entity_models(
                            resources, library, document, item_data,
                        )
                    } else {
                        horizon_client::item_render::ItemRenderer::load_with_library(
                            resources, library, item_data,
                        )
                    }
                })
                .map_err(|e| e.to_string());
                Ok((render, item_renderer, item_defaults))
            });
            // Nor the face visibility the mesher and the block entity
            // renderer cull with (19 MB).
            let visibility = Step::spawn(scope, parallel, "visibility", || {
                if headless {
                    return Ok(horizon_world::block_render::FaceVisibility::empty());
                }
                let occlusion = shared_occlusion(root, registry, occlusion)?;
                startup::time("core.visibility", || {
                    models::load_visibility_with_occlusion(root, occlusion)
                })
                .map_err(|e| e.to_string())
            });
            let biomes = Step::spawn(scope, parallel, "biomes", || {
                let biomes = Arc::new(
                    startup::time("core.biomes", || {
                        if headless {
                            Biomes::load_for_server(resources)
                        } else {
                            Biomes::load(resources)
                        }
                    })
                    .map_err(|e| e.to_string())?,
                );
                // A launch that names a world: its data preload needs only the
                // block registry and the biomes, so it starts here rather than
                // after the block models and facts (~250 ms later).
                if let Some(folder) = launch_world {
                    world_loading::preload_launch_world(
                        folder,
                        root,
                        resources.data_changes(),
                        registry,
                        biomes.clone(),
                        item_data.clone(),
                        additional_data,
                    );
                }
                Ok::<_, String>(biomes)
            });
            let environment = Step::spawn(scope, parallel, "environment", || {
                startup::time("core.environment", || Environment::load(resources.source()))
                    .map_err(|e| e.to_string())
            });
            let collision = Step::spawn(scope, parallel, "collision", || {
                startup::time("core.collision", || {
                    let read = horizon_world::level::data::snapshots::collision_stamps(root).ok();
                    collisions::load(root, registry).map(|table| (table, read))
                })
                .map_err(|e| e.to_string())
            });
            let gameplay = gameplay_tables(root, assets, parallel, progress, occlusion);
            (
                render.join(),
                gameplay,
                visibility.join(),
                biomes.join(),
                environment.join(),
                collision.join(),
            )
        },
    );
    // The packs' failure first: it rolls back whatever else failed.
    let (render, item_renderer, item_defaults) = match render {
        Ok(render) => render,
        Err(e) => return Ok(Err(e)),
    };
    let mut gameplay = gameplay?;
    let (collision, collision_read) = collision?;
    gameplay.behaviours_read = gameplay
        .behaviours_read
        .zip(collision_read)
        .map(|(read, collision)| [read, collision].concat());
    progress.set(3);
    Ok(Ok(CoreTables {
        item_data,
        item_defaults,
        entity_models,
        gameplay,
        biomes: biomes?,
        environment: environment?,
        visibility: visibility?,
        item_renderer: item_renderer?,
        collision: Arc::new(collision),
        assets,
        render,
    }))
}
/// The block facts, then the light tables beside the motion tables, which
/// both read them.
pub(super) fn gameplay_tables(
    root: &std::path::Path,
    assets: &Assets,
    parallel: bool,
    progress: &Progress,
    occlusion: &SharedOcclusion,
) -> std::result::Result<GameplayTables, String> {
    let facts_step = startup::step("core.block_facts");
    // The game folder's snapshot when it matches this build and these
    // sources: parsing the two documents below is most of this step.
    let mut behaviours_read = Some(Vec::new());
    let (facts, behaviour_sources) = match BlockFacts::load_snapshot(root, assets.registry) {
        Some(facts) => (facts, None),
        None => {
            // Stamps of the sources before they are read, so the background
            // snapshot store can skip its write if they change under the
            // load (metadata only; the hash stays on the store's thread).
            let stamps_before = horizon_world::level::data::snapshots::source_stamps(root).ok();
            // Read whole, then parsed from the buffer: `serde_json::from_reader`
            // pulls through a `BufReader` and is measurably slower on a file this
            // size than one read plus `from_slice`, which is how `BlockFacts` next
            // door already reads its own. Same value either way.
            let behaviour_json: serde_json::Value =
                horizon_world::json_file::read(&root.join("block-behaviours.json"))
                    .map_err(|e| e.to_string())?;
            let (facts, gameplay_projection) =
                BlockFacts::load_with_projection(root, assets.registry, &behaviour_json, parallel)
                    .map_err(|e| e.to_string())?;
            if let Some(stamps_before) = &stamps_before {
                facts.store_snapshot(root, assets.registry, stamps_before);
            }
            behaviours_read = stamps_before;
            (facts, Some((behaviour_json, gameplay_projection)))
        }
    };
    drop(facts_step);
    progress.set(2);
    let (light, motion) = std::thread::scope(|scope| {
        let light = Step::spawn(scope, parallel, "light", || {
            let occlusion = shared_occlusion(root, assets.registry, occlusion)?;
            startup::time("core.light", || {
                LightTables::load_with_occlusion(occlusion, &facts)
            })
            .map_err(|e| e.to_string())
        });
        let motion = startup::time("core.motion", || {
            let inventory = horizon_mod_package::enabled::EnabledMods::read(root)?;
            let conditions = horizon_world::conditions::LoadConditions::new(inventory.server_ids());
            let mut motion =
                MotionResources::load_with_conditions(root, assets, &facts, &conditions)?;
            // arismoko/horizon#812: the attribute types mods declare come first, appended
            // after every vanilla attribute in the sorted catalog order, so
            // the rows below may name a mod's own new attribute and the
            // network ids stay the same on every side running these mods.
            let declared = mod_api::__private::attribute_declarations();
            if !declared.is_empty() {
                motion.attributes =
                    std::sync::Arc::new(with_mod_attributes(&motion.attributes, &declared)?);
            }
            // arismoko/horizon#3728: then the bounds mods widen, on vanilla's attributes and
            // the declared ones alike, before anything reads a definition.
            let widenings = mod_api::__private::attribute_bounds_widenings();
            if !widenings.is_empty() {
                motion.attributes =
                    std::sync::Arc::new(with_mod_widened_bounds(&motion.attributes, &widenings)?);
            }
            // arismoko/horizon#845: a mod's declared attribute sets
            // (`EntityAttributeCreationEvent`) become their entity types' rows
            // in the live attribute map's catalog — the one record the mob
            // logic and the attribute sync read (arismoko/horizon#1493) — built from the
            // template's row, as the type's content row is.
            for declaration in mod_api::__private::entity_attribute_declarations().iter() {
                motion.attributes = std::sync::Arc::new(
                    motion
                        .attributes
                        .with_entity_row(
                            &declaration.id,
                            &declaration.template,
                            &declaration.attributes,
                        )
                        .map_err(|error| {
                            format!("mod entity attributes of {}: {error}", declaration.id)
                        })?,
                );
            }
            // arismoko/horizon#846: then the attributes mods add to existing types
            // (`EntityAttributeModificationEvent`, fired after the creation
            // event), on the same catalog rows.
            let modifications = mod_api::__private::entity_attribute_modifications();
            if !modifications.is_empty() {
                motion.attributes = std::sync::Arc::new(with_mod_attribute_additions(
                    &motion.attributes,
                    &modifications,
                )?);
            }
            Ok::<_, Box<dyn std::error::Error>>(motion)
        })
        .map_err(|e| e.to_string());
        (light.join(), motion)
    });
    Ok(GameplayTables {
        light: light?,
        motion: motion?,
        behaviour_sources,
        behaviours_read,
        facts,
    })
}

/// The catalog with the attribute types mods declared (arismoko/horizon#812,
/// `Registrar::declare_attribute`), appended after every vanilla attribute:
/// `Catalog::with_attributes` sorts them by declaring mod id, then attribute
/// id, and refuses a duplicate, naming it.
pub(super) fn with_mod_attributes(
    catalog: &horizon_world::attributes::entity::Catalog,
    declared: &[mod_api::__private::AttributeDeclaration],
) -> std::result::Result<horizon_world::attributes::entity::Catalog, String> {
    let added = declared
        .iter()
        .map(|declared| {
            Ok(horizon_world::attributes::entity::AddedAttribute {
                mod_id: declared.mod_id.clone(),
                id: declared.id.clone(),
                definition: horizon_world::attributes::Definition::ranged(
                    declared.default,
                    declared.min,
                    declared.max,
                )
                .map_err(|error| format!("mod attribute {}: {error}", declared.id))?,
                syncable: declared.syncable,
                tooltip: horizon_world::attributes::Tooltip {
                    sentiment: match declared.sentiment {
                        mod_api::Sentiment::Positive => {
                            horizon_world::attributes::Sentiment::Positive
                        }
                        mod_api::Sentiment::Negative => {
                            horizon_world::attributes::Sentiment::Negative
                        }
                        mod_api::Sentiment::Neutral => {
                            horizon_world::attributes::Sentiment::Neutral
                        }
                    },
                    display: match declared.tooltip.display {
                        mod_api::AttributeDisplay::Ranged => {
                            horizon_world::attributes::Display::Ranged
                        }
                        mod_api::AttributeDisplay::Percentage => {
                            horizon_world::attributes::Display::Percentage
                        }
                        mod_api::AttributeDisplay::Boolean => {
                            horizon_world::attributes::Display::Boolean
                        }
                    },
                    base_modifier: declared.tooltip.base_modifier.clone(),
                },
            })
        })
        .collect::<std::result::Result<Vec<_>, String>>()?;
    catalog
        .with_attributes(&added)
        .map_err(|error| format!("mod attribute declarations: {error}"))
}

/// The catalog with the attribute bounds mods widened (arismoko/horizon#3728,
/// `Registrar::widen_attribute_bounds`): the union of every ask, whatever the
/// load order. An unknown attribute, or a range without the attribute's
/// default, refuses the load, naming the mod.
pub(super) fn with_mod_widened_bounds(
    catalog: &horizon_world::attributes::entity::Catalog,
    widenings: &[mod_api::__private::AttributeBoundsWidening],
) -> std::result::Result<horizon_world::attributes::entity::Catalog, String> {
    let asks: Vec<_> = widenings
        .iter()
        .map(|ask| horizon_world::attributes::entity::WidenedBounds {
            mod_id: ask.mod_id.clone(),
            id: ask.id.clone(),
            min: ask.min,
            max: ask.max,
        })
        .collect();
    catalog
        .with_widened_bounds(&asks)
        .map_err(|error| format!("mod attribute bounds: {error}"))
}

/// The catalog with the attributes mods add to existing entity types
/// (arismoko/horizon#846, `EntityAttributeModificationEvent`), in registration order, so a
/// later addition of the same attribute wins. An unknown attribute or a type
/// without a row refuses the load, naming the type.
pub(super) fn with_mod_attribute_additions(
    catalog: &horizon_world::attributes::entity::Catalog,
    modifications: &[mod_api::__private::EntityAttributeModification],
) -> std::result::Result<horizon_world::attributes::entity::Catalog, String> {
    let mut catalog = catalog.clone();
    for modification in modifications {
        catalog = catalog
            .with_entity_additions(&modification.entity, &modification.attributes)
            .map_err(|error| {
                format!(
                    "mod entity attribute additions to {}: {error}",
                    modification.entity
                )
            })?;
    }
    Ok(catalog)
}

/// Each mob type mods added attributes to takes its grown catalog row
/// (`with_mod_attribute_additions`) as its attribute map and spawn fields, as
/// a declared set's type does (arismoko/horizon#845), so a new mob of the type spawns with
/// what the live map answers. A type with no mob type (the player) builds
/// its map from the catalog alone.
pub(super) fn take_modified_attribute_rows(
    types: &mut HashMap<String, horizon_client::mobs::MobType>,
    catalog: &horizon_world::attributes::entity::Catalog,
    modifications: &[mod_api::__private::EntityAttributeModification],
) {
    let modified: std::collections::BTreeSet<&str> = modifications
        .iter()
        .map(|modification| modification.entity.as_str())
        .collect();
    for entity in modified {
        if let (Some(kind), Some(row)) = (types.get_mut(entity), catalog.entity_row(entity)) {
            kind.take_attribute_row(Arc::new(row), catalog);
        }
    }
}

/// Load a prepared root without a mod selection. Keep this entry point available
/// to native mods even when the game itself uses the source-aware loader.
// `allow`, not `expect`: the SDK build makes this reachable, so an expectation goes unfulfilled there.
#[allow(
    dead_code,
    reason = "native mods can declare this loader as an internal"
)]
pub(super) fn load_resources(
    resolved: horizon_assets::resource_source::ResourceRoot,
    additional_data: Vec<Arc<horizon_client::datapack::DataPack>>,
    launch_world: Option<&str>,
    vanilla_root: &std::path::Path,
    settings: &Settings,
    started: Instant,
    menu: bool,
    role: impl Into<mods::LoadRole>,
    progress: &Progress,
    publish: &mut dyn FnMut(UiResources, &std::path::Path),
) -> Result<Loaded> {
    load_resources_with_source(
        resolved,
        None,
        additional_data,
        launch_world,
        vanilla_root,
        settings,
        started,
        menu,
        role,
        progress,
        &mut |ui, root, _| publish(ui, root),
    )
}

/// Registries whose ids are saved in world or player data; network-only registries such as
/// menus are left out.
const PERSISTENT_REGISTRIES: [&str; 15] = [
    "minecraft:item",
    "minecraft:entity_type",
    "minecraft:block_entity_type",
    "minecraft:fluid",
    "minecraft:mob_effect",
    "minecraft:potion",
    "minecraft:villager_profession",
    "minecraft:villager_type",
    "minecraft:attribute",
    "minecraft:data_component_type",
    "minecraft:game_rule",
    "minecraft:custom_stat",
    "minecraft:stat_type",
    "minecraft:point_of_interest_type",
    "minecraft:memory_module_type",
];

/// The mod namespaces with entries in the persistent registries named in `builtin` or among
/// `extra` names, sorted and distinct; `minecraft` is left out.
fn persistent_registry_namespaces<'a>(
    builtin: &'a horizon_protocol::registry::Builtin,
    extra: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let names = PERSISTENT_REGISTRIES
        .iter()
        .filter_map(|registry| builtin.get(registry))
        .flat_map(|ids| ids.names.iter().map(String::as_str))
        .chain(extra);
    horizon_client::save::level_mods::mod_namespaces(names)
}

/// The synchronous launch loads both phases; an ordinary launch returns the
/// core bundle while the rest worker keeps loading. `launch_world`: the world
/// the launch opens, whose data is preloaded meanwhile.
pub(super) fn load_resources_with_source(
    mut resolved: horizon_assets::resource_source::ResourceRoot,
    mod_sources: Option<&mods::ModsState>,
    additional_data: Vec<Arc<horizon_client::datapack::DataPack>>,
    launch_world: Option<&str>,
    vanilla_root: &std::path::Path,
    settings: &Settings,
    started: Instant,
    menu: bool,
    role: impl Into<mods::LoadRole>,
    progress: &Progress,
    publish: &mut dyn FnMut(
        UiResources,
        &std::path::Path,
        &horizon_assets::resource_source::ResourceSource,
    ),
) -> Result<Loaded> {
    // Another test's first `Game::new` would otherwise install the runtime, and move the
    // phase to thread storage, while this load holds a phase guard.
    #[cfg(test)]
    super::Game::initialize_mod_runtime_for_tests();
    let load_role: mods::LoadRole = role.into();
    let role = load_role.execution;
    let mut root = resolved.prepared().to_path_buf();
    let headless = !role.is_client();
    let (runtime_sprites, texture_atlases) = if headless {
        (Vec::new(), Vec::new())
    } else {
        (
            client_reload::collect_runtime_sprites(),
            client_reload::collect_texture_atlases(),
        )
    };
    resolved = client_reload::stage_runtime_sprites(resolved, &runtime_sprites);
    resolved = client_reload::stage_texture_atlases(resolved, &texture_atlases);
    // Battery Mode is a client's: a dedicated server keeps its pools whole. Fixed
    // here, before any pool size is read or a pool starts; a later change waits
    // for the next launch.
    horizon_threads::sizing::set_battery(settings.horizon.battery && !headless);
    let threads = settings.horizon.worker_threads();
    // One pool of workers for every level's streaming, the client's and the
    // server thread's (horizon_threads::jobs), sized before any world opens.
    if settings.horizon.workers > 0 {
        horizon_threads::jobs::configure(threads);
    } else {
        horizon_threads::jobs::configure_automatic(threads);
    }
    horizon_client::sprites::set_texture_budget(settings.horizon.texture_budget_mib);
    horizon_client::sprites::set_pbr_budget(settings.horizon.pbr_budget_mib);
    horizon_client::sprites::set_labpbr_maps(shader_packs::picks_material_pack(settings));
    // Stage A: the menu bundle (atlas and panorama). With a loading screen it is
    // published at once so the title screen can appear while the world bundle
    // loads; the synchronous launch instead carries it in `Loaded`.
    let mut pack_error = None;
    // A dedicated server builds only the font (UiResources::server), as the
    // integrated server's game does: the full atlas and panorama are 144 MB.
    let load_ui = |source: &horizon_assets::resource_source::ResourceSource| {
        let _step = startup::step("ui.load");
        if headless {
            UiResources::server(source)
        } else {
            UiResources::load(source).map(|ui| {
                ui.with_splashes(
                    source,
                    vanilla_root,
                    settings.extras.skip_modded_splashes_if_vanilla_modified,
                )
            })
        }
    };
    // The menu bundle loads on this thread while workers build the world
    // bundle's core tables from the same root (`load_core`). A pack failure
    // in either starts both again with the game's own resources
    // (Minecraft.rollbackResourcePacks).
    let parallel = threads > 1;
    let mut offer = |ui: UiResources,
                     root: &std::path::Path,
                     source: &horizon_assets::resource_source::ResourceSource| {
        if menu {
            log::info!(
                "Horizon: UI bundle ready after {} ms",
                started.elapsed().as_millis()
            );
            publish(ui, root, source);
            None
        } else {
            Some(ui)
        }
    };
    let mut can_rollback = true;
    let (core, loaded_gui, resolved) = loop {
        let (ui, core) = std::thread::scope(|scope| {
            let core = Step::spawn(scope, parallel, "core", || {
                // A failed pack starts core again from the game's own
                // resources, which the world's preload must read: with packs
                // it waits for the core that loaded.
                let early = launch_world.filter(|_| root == vanilla_root);
                startup::time("core", || {
                    load_core(
                        &resolved,
                        &additional_data,
                        load_role,
                        parallel,
                        progress,
                        early,
                    )
                })
            });
            let ui = load_ui(resolved.source()).map(|ui| offer(ui, &root, resolved.source()));
            (ui, core.join())
        });
        let failure = match (ui, core) {
            (Ok(gui), Ok(Ok(core))) => break (core, gui, resolved),
            (Err(e), _) if can_rollback => e.to_string(),
            (_, Ok(Err(e))) if can_rollback => e,
            (_, Ok(Err(e))) => {
                return Err(format!(
                    "{e}\nPrepare resources with the launcher, or: horizon-prepare --prepare"
                )
                .into());
            }
            (_, Err(e)) => return Err(e.into()),
            (Err(e), Ok(Ok(_))) => return Err(e),
        };
        let failure = horizon_client::mod_content::discard_if_named(resolved.prepared(), &failure)
            .unwrap_or(failure);
        log::warn!(
            "Horizon: resource packs failed to load ({failure}); using the default resources"
        );
        pack_error = Some(failure);
        can_rollback = false;
        root = vanilla_root.to_path_buf();
        resolved = client_reload::stage_runtime_sprites(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            &runtime_sprites,
        );
        resolved = client_reload::stage_texture_atlases(resolved, &texture_atlases);
    };
    // Every loaded game publishes scalar registry keys, including callers that
    // load a prepared root directly instead of building a mod content overlay.
    crate::game::mods::register_iterated_registries(resolved.prepared())?;
    log::info!("load core tables: {:.2}s", started.elapsed().as_secs_f32());
    let CoreTables {
        item_data,
        item_defaults,
        entity_models,
        assets,
        render,
        item_renderer,
        visibility,
        gameplay:
            GameplayTables {
                behaviour_sources,
                behaviours_read,
                facts,
                light,
                motion,
            },
        biomes,
        environment,
        collision,
    } = core;
    let assets = Arc::new(assets);
    let render = Arc::new(render);
    // The namespaces of the mod block states registered now: what every level.dat saved from
    // here on records, and what a world is checked against before it opens (`level_mods`). A
    // launch world's data preload, which may already have started, reads no mod records; its
    // open, which checks them, waits for these resources.
    {
        use horizon_client::save::level_mods;
        let registry = assets.registry;
        let names = (0..registry.len() as u32)
            .filter_map(|id| registry.state(horizon_world::registry::BlockStateId(id)))
            .map(|state| state.name.as_str());
        level_mods::set_block_namespaces(Some(level_mods::mod_namespaces(names)));
    }
    // The namespaces of the mod entries in the persistent registries: item stacks, chunk
    // entities, block entities, fluids and mob effects hold these ids, and saved data or item
    // components name potions, villager professions and types, attributes, data component
    // types, game rules, statistics, points of interest and memory modules by id. The
    // data-driven world registries (mob variants, biomes, trims, ...) are named by id in saved
    // data and item components so are recorded from their files below. A world can lose them
    // when the mod that registered them is gone. Recorded beside `BlockNamespaces` and checked
    // against a world before it opens (`level_mods`).
    {
        use horizon_client::save::level_mods;
        use horizon_protocol::registry::Builtin;
        let path = Builtin::require(resolved.prepared())?;
        // The content overlay already added the mods' entries to this report; native mods
        // declare their custom statistics, attributes, game rules, general entity types and
        // data component types outside it.
        let builtin = horizon_client::lan::data::with_custom_stats(Builtin::load(&path)?);
        let declared_attributes = mod_api::__private::attribute_declarations();
        let declared_attributes = declared_attributes
            .iter()
            .map(|declared| declared.id.as_str());
        let declared_game_rules = mod_api::__private::game_rules();
        let declared_game_rules = declared_game_rules
            .iter()
            .map(|declared| declared.name.as_str());
        let declared_entities = mod_api::__private::general_entity_type_declarations();
        let declared_entities = declared_entities
            .iter()
            .map(|declared| declared.id.as_str());
        let custom_components = horizon_protocol::item::custom::entries().map(|(_, name)| name);
        let declared: Vec<&str> = declared_attributes
            .chain(declared_game_rules)
            .chain(declared_entities)
            .chain(custom_components)
            .collect();
        let mut namespaces = persistent_registry_namespaces(&builtin, declared.iter().copied());
        let data_namespaces = level_mods::registry_entry_namespaces(resolved.data_changes());
        // The mods' `without_mod` replacements, against everything registered.
        if let Some(replacements) = level_mods::replacements() {
            let registry = assets.registry;
            let blocks = (0..registry.len() as u32)
                .filter_map(|id| registry.state(horizon_world::registry::BlockStateId(id)))
                .map(|state| state.name.as_str());
            let items = (builtin.get("minecraft:item"))
                .into_iter()
                .flat_map(|ids| ids.names.iter().map(String::as_str));
            // Any other registered content of a namespace has nothing to stand in for it.
            let other_names = (PERSISTENT_REGISTRIES.iter())
                .filter(|name| **name != "minecraft:item")
                .filter_map(|name| builtin.get(name))
                .flat_map(|ids| ids.names.iter().map(String::as_str))
                .chain(declared.iter().copied());
            let mut others = level_mods::mod_namespaces(other_names);
            others.extend(data_namespaces.iter().cloned());
            let resolved = replacements.resolve(blocks, items, others.iter().map(String::as_str));
            // The block entity data stays, but another type of block cannot use it.
            for (id, to) in &resolved.blocks {
                if let Some(kind) = level_mods::unreadable_block_entity(id, to) {
                    log::warn!(
                        "Horizon: {id}: without_mod: {to} has no {kind} block entity, so it cannot use what {id} holds"
                    );
                }
            }
            level_mods::set_replacements(Some(resolved));
        }
        namespaces.extend(data_namespaces);
        namespaces.sort();
        namespaces.dedup();
        level_mods::set_registry_namespaces(Some(namespaces));
    }
    if let Some(folder) = launch_world {
        world_loading::preload_launch_world(
            folder,
            &root,
            resolved.data_changes(),
            assets.registry,
            biomes.clone(),
            item_data.clone(),
            &additional_data,
        );
    }
    api_values::resolve_block_definitions(assets.registry)?;
    mods::extend_poi_types(assets.registry);
    mods::register_cauldron_fluid_contents(assets.registry);
    let tables = Arc::new(startup::time("pack.mesh_tables", || {
        MeshTables::new(
            &assets,
            &render,
            &facts,
            visibility,
            api_values::mod_tint_values(assets.registry)?,
        )
        .map(|tables| {
            // The packs' Polytone colormaps only tint what a client draws
            // (terrain, particles); a server skips the scan of their files.
            if headless {
                tables
            } else {
                tables.with_polytone_colormaps(resolved.source(), assets.registry)
            }
        })
    })?);
    let pack_step = startup::step("pack.assemble");
    let mut pack = PackResources::assemble(
        &resolved,
        assets.clone(),
        render,
        tables,
        item_renderer,
        biomes.clone(),
        Arc::new(light),
        item_data.defaults(),
        !headless,
    );
    pack.additional_data = additional_data.into();
    drop(pack_step);
    log::info!("load pack tables: {:.2}s", started.elapsed().as_secs_f32());
    progress.set(4);
    if !menu {
        horizon_client::ui::load_metadata(resolved.source());
        horizon_client::lang::set(horizon_client::lang::Language::load(
            &[&pack.source],
            &settings.language,
        ));
    }
    progress.set(5);
    let suffocation =
        horizon_client::mobs::suffocation::bind(collision.clone(), &motion.causes_suffocation)?;
    let resources = Resources {
        core: WorldCore {
            item_data,
            facts,
            biomes: biomes.clone(),
            environment,
            collision,
            motion,
            suffocation,
            spawn_registries: horizon_client::mobs::finalize::SpawnRegistries::load(&root),
            threads,
        },
        rest: std::sync::OnceLock::new(),
        block_entity_reach: std::sync::OnceLock::new(),
    };
    let resources = Arc::new(resources);
    if menu {
        log::info!(
            "Horizon: core-ready after {} ms",
            started.elapsed().as_millis()
        );
    }
    // The block entity renderer's face visibility: the meshes' own, whose
    // shapes already hold their faces, not a second load of the same tables.
    let visibility = pack.context.tables.visibility.clone();
    // Capture the owning load's registrations and switches before handing off to the worker.
    let conditions = world_rest::initial_conditions(resolved.prepared(), mod_sources)?;
    let rest_loader = if menu {
        let resources = resources.clone();
        let resource_root = resolved.clone();
        let vanilla_root = vanilla_root.to_owned();
        let entity_models = entity_models.clone();
        let rest_progress = progress.clone();
        let progress = progress.clone();
        let handle = horizon_guest_stack::builder()
            .name("world-rest-loader".into())
            .spawn(move || {
                let _step = startup::step("rest");
                let rest = world_rest::load_world_rest(
                    &resource_root,
                    conditions,
                    &resources,
                    &assets,
                    behaviour_sources.as_ref(),
                    behaviours_read.as_ref(),
                    entity_models.as_deref(),
                    item_defaults.as_ref(),
                    visibility,
                    &progress,
                    started,
                    true,
                )
                .map_err(|error| {
                    let error = error.to_string();
                    horizon_client::mod_content::discard_if_named(resource_root.prepared(), &error)
                        .unwrap_or(error)
                })?;
                resources
                    .rest
                    .set(rest)
                    .map_err(|_| "world resources already loaded".to_owned())?;
                progress.set(9);
                log::info!(
                    "Horizon: rest-ready after {} ms",
                    started.elapsed().as_millis()
                );
                write_prepared_files(vanilla_root);
                Ok(())
            })?;
        Some(WorldRestLoader {
            progress: rest_progress,
            handle,
        })
    } else {
        let rest = world_rest::load_world_rest(
            &resolved,
            conditions,
            &resources,
            &assets,
            behaviour_sources.as_ref(),
            behaviours_read.as_ref(),
            entity_models.as_deref(),
            item_defaults.as_ref(),
            visibility,
            progress,
            started,
            !headless,
        )?;
        resources
            .rest
            .set(rest)
            .map_err(|_| "world resources already loaded")?;
        None
    };
    // The world tables load (above) while the handoff's CPU work is done: the
    // world renderer's textures, the item glint's layout and the sound events
    // beside the game's own tables, so the menu keeps moving (#27765). A failure
    // here waits for the tail, so no tail worker outlives its pack-loader generation.
    let prepared_at = Instant::now();
    let (game_cpu, renderer_cpu, sounds) = if menu {
        let (game_cpu, renderer_cpu, sounds) = std::thread::scope(|scope| {
            // A role with no window never uploads these textures (a server
            // prepares none); `build_renderer` prepares its own when handed none.
            let textures = (!headless).then(|| {
                Step::spawn(scope, parallel, "textures", || {
                    startup::time("handoff.renderer_textures", || {
                        prepare_renderer_textures(&pack)
                    })
                })
            });
            let glint = (!headless).then(|| {
                Step::spawn(scope, parallel, "glint", || {
                    startup::time("handoff.item_glint", || {
                        // `build_renderer` asks again, and reports a failure.
                        let _ = pack.item_renderer.prepare_glint_atlas(
                            horizon_client::hud::atlas_limit(),
                            (
                                settings.file.int("textureFiltering"),
                                settings.file.int("maxAnisotropyBit"),
                            ),
                        );
                    })
                })
            });
            let sounds = (!headless).then(|| {
                Step::spawn(scope, parallel, "sounds", || {
                    startup::time("handoff.sounds", || {
                        horizon_client::sound_events::SoundRegistry::load(&pack.source)
                    })
                })
            });
            let game_cpu = startup::time("handoff.game_cpu", || {
                GameCpuResources::load(&resolved, entity_models.as_deref())
            });
            if let Some(glint) = glint {
                glint.join();
            }
            (
                game_cpu,
                textures.map(|textures| textures.join()),
                sounds.map(|sounds| sounds.join()),
            )
        });
        let game_cpu = match game_cpu {
            Ok(game_cpu) => game_cpu,
            Err(error) => {
                if let Some(tail) = rest_loader {
                    let _ = tail.handle.join();
                }
                return Err(error);
            }
        };
        log::info!(
            "Horizon: handoff CPU resources prepared on worker in {} ms",
            prepared_at.elapsed().as_millis()
        );
        (Some(game_cpu), renderer_cpu, sounds)
    } else {
        (None, None, None)
    };
    // The client reload listeners register once before any prepare runs (no
    // game exists yet) and prepare here beside the rest of the load, against
    // the same merged root; the game applies them at handoff. A dedicated
    // server never fires the client event. A failed prepare keeps the game
    // running without mod reload listeners, like the reload path's rollback.
    let client_applies = if headless {
        Vec::new()
    } else {
        match client_reload::stage_client_reload(
            resolved.source(),
            client_reload::register_startup_client_reload_listeners(),
            mod_api::__private::ModPhase::Setup,
        ) {
            Ok(steps) => steps,
            Err(error) => {
                log::warn!("Horizon: resource reload failed: {error}");
                Vec::new()
            }
        }
    };
    Ok(Loaded {
        game_cpu,
        entity_models,
        renderer_cpu,
        renderer_upload: None,
        sounds,
        root,
        pack_error,
        resources,
        rest_loader,
        client_applies,
        pack,
        gui: loaded_gui,
    })
}

/// Write the prepared folder's `horizon-data.bin` when it has none the game
/// can use: on a thread of its own, at idle priority, once the start is done.
/// This start has just read the folder's files (they are in the disk cache);
/// the next starts read them from one file (arismoko/horizon#1961).
pub(super) fn write_prepared_files(root: PathBuf) {
    use horizon_core::prepared_files;
    if prepared_files::open(&root).is_some() || !root.join("horizon-resources.json").is_file() {
        return;
    }
    let pending = horizon_core::background_writes::begin();
    let spawned = horizon_guest_stack::builder()
        .name("Prepared data file".into())
        .spawn(move || {
            let _pending = pending;
            horizon_threads::idle_current();
            let started = Instant::now();
            match prepared_files::write(&root) {
                Ok(()) => log::info!(
                    "Horizon: wrote {} in {} ms",
                    prepared_files::FILE_NAME,
                    started.elapsed().as_millis()
                ),
                Err(e) => log::info!("Horizon: {} not written: {e}", prepared_files::FILE_NAME),
            }
        });
    if let Err(e) = spawned {
        log::info!(
            "Horizon: {} not written: {e}",
            horizon_core::prepared_files::FILE_NAME
        );
    }
}

/// `--warm-cache`: the loads a start does that keep a snapshot in the game folder's
/// `.horizon-cache` (the behaviours, the registry, the block facts, the network recipes and
/// `horizon-data.bin`), then wait for the writers that run beside them. A snapshot that is
/// valid for this build and these sources is read, not written again.
pub(super) fn prepare_caches(
    options: &Options,
    settings: &Settings,
    vanilla_root: PathBuf,
    started: Instant,
) -> Result<()> {
    let selected_root =
        packs::startup_root(&vanilla_root, &settings.resource_packs, &[], &options.mods)
            .or_else(|_| mods::content_root(&vanilla_root, &options.mods))?;
    let loaded = load_resources_with_source(
        selected_root,
        Some(&options.mods),
        pack_finders::data_packs(&options.mods),
        None,
        &vanilla_root,
        settings,
        started,
        false,
        mods::LoadRole::startup(options.execution_role),
        &Progress::new(),
        &mut |_, _, _| {},
    )?;
    // Finish the data file first: `sync_data` fingerprints the resources root for the
    // recipe snapshot's key, top-level files included, so a `horizon-data.bin` created
    // afterwards would invalidate the snapshot just written and the next start would
    // build it again. An existing file skips the write, as on an ordinary start.
    write_prepared_files(vanilla_root);
    let data_file_done =
        horizon_core::background_writes::wait_idle(std::time::Duration::from_secs(300));
    // The data a world's first entry reads, where the recipe snapshot is made.
    lan::sync::sync_data(
        &loaded.root,
        &loaded.resources.core.item_data,
        &horizon_world::loot::PackOverlay::NONE,
    )?;
    // A writer still pending after five minutes fails the run: the launcher discards this
    // process's output and checks only its exit status, so a warning here would read as a
    // prepared cache. Snapshots already written stay written.
    if !data_file_done
        || !horizon_core::background_writes::wait_idle(std::time::Duration::from_secs(300))
    {
        return Err("some cache files were still being written after five minutes".into());
    }
    Ok(())
}
