//! Entering a world without blocking the window: the deferred entry, world creation, the world
//! resources' background load, and the world's own content tables.
use super::*;
use horizon_assets::resource_source::ResourceSource;
use horizon_client::block_transform::Transformers;
use horizon_client::dispense_behavior::{self, Behaviors};
use horizon_client::lan::data::world::{Definitions, Refused};
use horizon_client::mobs::{sulfur_cube, trial_spawner};

/// A dimension type, its timelines by name, and the environment they make.
type BoundType = (serde_json::Value, Vec<String>, Environment);

/// `RegistryDataLoader.WORLDGEN_REGISTRIES` are frozen for the server lifetime,
/// unlike recipes and loot. A reload shares this exact set with the old tables.
pub(super) struct BoundWorld {
    pub(super) owner: std::path::PathBuf,
    pub(super) files: Arc<Definitions>,
    pub(super) markers: HashMap<String, HashMap<String, chat::TimeMarker>>,
    pub(super) tests: test_instances::Tests,
    transformers: Transformers,
    pub(super) dispense_behaviors: Behaviors,
    environments: HashMap<String, BoundType>,
    /// The levels whose stem writes its dimension type out. Such a type has no id of its own and
    /// goes by its level's, which can also be a registered type's (`minecraft:overworld`).
    inline_environments: HashMap<String, BoundType>,
    spawners: Arc<trial_spawner::Configs>,
    sulfur: Arc<sulfur_cube::Archetypes>,
}

type BoundDefinitions = (
    test_instances::Tests,
    Transformers,
    Behaviors,
    trial_spawner::Configs,
    sulfur_cube::Archetypes,
);

/// A level or dimension type waiting for its environment: its name, its JSON, its timeline ids,
/// the environment they are layered over and those timelines.
type Unlayered<'a> = (
    &'a str,
    &'a serde_json::Value,
    Vec<String>,
    &'a Environment,
    Vec<&'a horizon_world::environment_timeline::Timeline>,
);

/// Each one's environment, built beside the others: every build reads all the biomes again.
/// The results are in the order given, so the first error is the one a single thread would meet.
fn layer_environments(waiting: &[Unlayered<'_>]) -> Vec<std::result::Result<Environment, String>> {
    let lanes = horizon_client::parallel::helper_lanes().min(8);
    horizon_client::parallel::par_map_on(waiting, 2, lanes, |part, out| {
        out.extend(part.iter().map(|(_, json, _, base, layers)| {
            base.with_timelines(json, layers, &[])
                .map_err(|error| error.to_string())
        }));
    })
}

/// `here` on this thread with `beside` on a helper, or `beside` first on this one when there is
/// no thread to spare or the helper does not start.
fn run_beside<A: Send, B>(
    threads: usize,
    beside: impl FnOnce() -> A + Send,
    here: impl FnOnce() -> B,
) -> (A, B) {
    if threads <= 1 {
        return (beside(), here());
    }
    // A failed spawn drops its closure, so the work stays here for whichever thread takes it.
    let beside = std::sync::Mutex::new(Some(beside));
    let run = || {
        let work = beside
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .expect("world table work runs once");
        work()
    };
    std::thread::scope(
        |scope| match horizon_guest_stack::builder().spawn_scoped(scope, run) {
            Ok(helper) => {
                let here = here();
                let beside = helper
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
                (beside, here)
            }
            Err(_) => (run(), here()),
        },
    )
}

/// The movement and climbing tables of `items`' block tags.
fn motion_tables(
    registry: &horizon_world::registry::BlockRegistry,
    blocks: &horizon_world::movement_properties::BoundMovementProperties,
    trapdoors: &std::collections::BTreeSet<String>,
    items: &Items,
) -> std::io::Result<(
    horizon_world::movement_properties::BoundMovementProperties,
    horizon_world::climbing::ClimbingRegistry,
)> {
    let block_tag_set = |name: &str| -> std::collections::BTreeSet<String> {
        items
            .block_tags
            .get(name)
            .into_iter()
            .flatten()
            .filter(|block| registry.default_state(block).is_some())
            .cloned()
            .collect()
    };
    let movement = blocks.rebind(
        registry,
        &horizon_world::movement_properties::MovementTags {
            fences: block_tag_set("minecraft:fences"),
            walls: block_tag_set("minecraft:walls"),
            suppresses_bounce: block_tag_set("minecraft:suppresses_bounce"),
        },
    )?;
    let climbing = horizon_world::climbing::ClimbingRegistry::new(
        registry,
        trapdoors,
        &block_tag_set("minecraft:climbable"),
        &block_tag_set("minecraft:can_glide_through"),
    )?;
    Ok((movement, climbing))
}

impl Game<'_> {
    /// The registries whose definitions name entries of others.
    fn bind_definitions(
        &self,
        files: &Definitions,
        items: &Items,
        damage: &horizon_world::damage_source::Catalog,
    ) -> std::result::Result<BoundDefinitions, Refused> {
        let tests = test_instances::Tests::bind(files, &self.ui.rules)?;
        for (id, list) in files.entries("block_transformer") {
            for transform in list.as_array().unwrap() {
                if let Some(raw) = transform["sound"].as_str() {
                    let sound = horizon_client_core::identifier::parse_identifier(raw).unwrap();
                    if !items
                        .component_registry
                        .ids("minecraft:sound_event")
                        .contains(&sound)
                    {
                        let why = format!("unknown sound_event {sound}");
                        return Err(Refused::new("block_transformer", id, why));
                    }
                }
            }
        }
        let transformers = Transformers::from_entries(
            &self.pack.assets.registry,
            files.entries("block_transformer"),
            files.entries("worldgen/block_state_provider"),
        )?;
        let dispense_behaviors = dispense_behavior::bind(files, items, &transformers)?;
        let spawners = trial_spawner::Configs::bind(files)?;
        let sulfur =
            sulfur_cube::Archetypes::bind(files, items, &self.res.motion().attributes, &|name| {
                horizon_client::mobs::NamedDamage::registered(damage, name)
            })?;
        Ok((tests, transformers, dispense_behaviors, spawners, sulfur))
    }

    /// `content` holds the content mods' files: one that is refused is left out and logged.
    fn bind_world_registries(
        &self,
        root: &std::path::Path,
        overlay: &horizon_world::loot::PackOverlay,
        content: &ResourceSource,
        items: &Items,
        damage: &horizon_world::damage_source::Catalog,
    ) -> Result<BoundWorld> {
        let mut files = Definitions::load_for_world(root, overlay, content)?;
        let (tests, transformers, dispense_behaviors, spawners, sulfur) = loop {
            match self.bind_definitions(&files, items, damage) {
                Ok(bound) => break bound,
                Err(refused) if files.leave_out(&refused, root, overlay, content) => {}
                Err(refused) => return Err(refused.into()),
            }
        };
        let files = Arc::new(files);
        let (spawners, sulfur) = (Arc::new(spawners), Arc::new(sulfur));
        let dimensions = Definitions::dimensions(root, overlay)?;
        // Bind in order up to the first refusal, which comes after the errors of the
        // environments before it.
        let mut waiting: Vec<Unlayered<'_>> = Vec::with_capacity(dimensions.len());
        let mut refused = None;
        for (name, json, _) in &dimensions {
            let ids = match files.bind_dimension(json) {
                Ok(ids) => ids,
                Err(why) => {
                    refused = Some(format!("dimension_type {name}: {why}"));
                    break;
                }
            };
            let layers = ids.iter().map(|id| &files.timelines[id]).collect();
            waiting.push((name, json, ids, self.res.environment_of(name), layers));
        }
        let layered = layer_environments(&waiting);
        let mut environments = HashMap::new();
        for ((name, json, ids, ..), environment) in waiting.into_iter().zip(layered) {
            environments.insert(name.to_owned(), (json.clone(), ids, environment?));
        }
        if let Some(why) = refused {
            return Err(why.into());
        }
        let mut inline_environments = HashMap::new();
        for (level, json) in Environment::level_types() {
            let Some((registered, _, _)) = environments.get(&level) else {
                continue; // `Environment::for_level` answers for it
            };
            let facts = horizon_core::LevelKey::parse(&level)
                .map(horizon_world::dimension_type::DimensionFacts::of_level);
            if registered == json || facts.is_ok_and(|facts| facts.id != level) {
                continue; // the registered type, or a stem naming another one
            }
            let ids = files
                .bind_dimension(json)
                .map_err(|why| format!("dimension type of {level}: {why}"))?;
            let layers: Vec<_> = ids.iter().map(|id| &files.timelines[id]).collect();
            let environment = self
                .res
                .environment_of(&level)
                .with_timelines(json, &layers, &[])?;
            inline_environments.insert(level, (json.clone(), ids, environment));
        }
        let mut markers = HashMap::new();
        for (id, _) in files.entries("timeline") {
            let t = &files.timelines[id];
            // The ticks as the codec read them: a data pack may write `6000.0`.
            for marker in &t.markers {
                let name = horizon_client_core::identifier::parse_identifier(&marker.id).unwrap();
                markers
                    .entry(t.clock.clone())
                    .or_insert_with(HashMap::new)
                    .insert(
                        name,
                        chat::TimeMarker {
                            ticks: i64::from(marker.ticks),
                            period: t.period.map(i64::from),
                            show: marker.show_in_commands,
                        },
                    );
            }
        }
        Ok(BoundWorld {
            owner: self.world_root.clone(),
            files,
            tests,
            transformers,
            dispense_behaviors,
            environments,
            inline_environments,
            spawners,
            sulfur,
            markers,
        })
    }

    pub(super) fn transformers(&self) -> &Transformers {
        if let Some(remote) = &self.remote {
            return remote
                .transformers
                .as_ref()
                .unwrap_or_else(|| self.res.transformers());
        }
        self.world_tables
            .as_ref()
            .map_or_else(|| self.res.transformers(), |t| &t.bound.transformers)
    }

    pub(super) fn bound_environment(&self, dim: Dim) -> Option<&Environment> {
        if let Some(remote) = &self.remote {
            return remote.level_environment.as_ref().map(|env| &env.base);
        }
        if let Some((_, env)) = self.test_timelines.get(&dim) {
            return Some(env);
        }
        self.world_tables
            .as_ref()?
            .bound
            .environment(dim.id(), &self.dimension_type_of(dim).id)
    }

    /// `TestEnvironmentDefinition.Timelines.setup` builds from the default
    /// layers, not from a previously activated test's additional tracks.
    pub(super) fn set_test_timelines(
        &mut self,
        dim: Dim,
        next: Option<Vec<String>>,
    ) -> Option<Vec<String>> {
        let old = self.test_timelines.remove(&dim).map(|(ids, _)| ids);
        self.sky_darken_memo.set(None);
        if let Some(ids) = next
            && let Some(tables) = &self.world_tables
        {
            let bound = &tables.bound;
            let name = &self.dimension_type_of(dim).id;
            if let Some((json, layers, _)) = bound.level_type(dim.id(), name) {
                let base: Vec<_> = layers.iter().map(|id| &bound.files.timelines[id]).collect();
                let extra: Vec<_> = ids.iter().map(|id| &bound.files.timelines[id]).collect();
                let env = self
                    .res
                    .environment_of(name)
                    .with_timelines(json, &base, &extra)
                    .expect("validated environment and test timelines");
                self.test_timelines.insert(dim, (ids, env));
            }
        }
        old
    }
}

impl BoundWorld {
    /// Level shapes and their other facts are established before the data pack
    /// registries open. Publish the exact holder set the attribute system uses,
    /// including custom clocks on types whose timelines are a named tag.
    pub(super) fn publish_level(&self, key: horizon_core::LevelKey) {
        use horizon_world::dimension_type::DimensionFacts;
        let facts = DimensionFacts::of_level(key);
        let Some((json, names, _)) = self.level_type(key.id(), &facts.id) else {
            return;
        };
        // A held time's clock is already settled: the type's JSON may name none, or a
        // shared one that must not be held.
        let clock = match facts.fixed_time {
            Some(_) => facts.default_clock.clone(),
            None => json["default_clock"]
                .as_str()
                .and_then(horizon_client_core::identifier::parse_identifier),
        };
        if facts.timelines != *names || facts.default_clock != clock {
            let mut resolved = facts.clone();
            resolved.timelines.clone_from(names);
            resolved.default_clock = clock;
            DimensionFacts::add_level(key, Box::leak(Box::new(resolved)));
        }
    }

    pub(super) fn environment(&self, level: &str, dimension_type: &str) -> Option<&Environment> {
        self.level_type(level, dimension_type)
            .map(|(_, _, environment)| environment)
    }

    /// The type of `level`: the one its stem writes out, or the registered `dimension_type`.
    fn level_type(&self, level: &str, dimension_type: &str) -> Option<&BoundType> {
        self.inline_environments
            .get(level)
            .or_else(|| self.environments.get(dimension_type))
    }
}

fn same_component_damage_registry(
    items: &Items,
    damage: &horizon_world::damage_source::Catalog,
) -> bool {
    let ids = items.component_registry.ids("minecraft:damage_type");
    ids.len() == damage.entries().count()
        && damage
            .entries()
            .all(|(_, entry)| ids.binary_search(&entry.name).is_ok())
        && items
            .component_registry
            .tags("minecraft:damage_type")
            .iter()
            .map(String::as_str)
            .eq(damage.tags())
}

fn same_enchantment_damage_tags(
    items: &Items,
    damage: &horizon_world::damage_source::Catalog,
) -> bool {
    let tags = &items.enchantments.damage_tags;
    tags.len() == damage.tags().count()
        && damage.tags().all(|tag| {
            tags.get(tag).is_some_and(|members| {
                members.len() == damage.tag_members(tag).count()
                    && damage
                        .tag_members(tag)
                        .all(|member| members.contains(member))
            })
        })
}

/// Whether an installed mod can make the world's recipe, station or profession tables differ
/// from the ones built at resource load: it decodes recipes, answers their ingredients, adds
/// recipe property sets or declares villager professions.
pub(super) fn mods_shape_recipe_tables() -> bool {
    use mod_api::HookId;
    !mod_api::__private::parts_installation::recipe_serializers().is_empty()
        || [
            HookId::Ingredient,
            HookId::RecipePropertySets,
            HookId::RegisterVillagerProfessions,
        ]
        .into_iter()
        .any(mod_api::__private::listened)
}

/// Owned inputs for [`horizon_world::loot::PackOverlay`], assembled the same way for world open,
/// `/reload`, and offline world conversion.
pub(super) struct PackOverlayData {
    pub(super) files: Vec<(String, Vec<Vec<u8>>)>,
    pub(super) conditions: horizon_world::conditions::LoadConditions,
    pub(super) hidden: Vec<horizon_world::pack_filter::PackFilter>,
}

impl PackOverlayData {
    pub(super) fn as_overlay(&self) -> horizon_world::loot::PackOverlay<'_> {
        horizon_world::loot::PackOverlay {
            conditions: &self.conditions,
            files: &self.files,
            hidden: &self.hidden,
        }
    }
}

/// Build the world's pack overlay files (mod content, native `data_pack_files` contributions, and
/// enabled world datapacks) together with feature- and mod-conditioned [`LoadConditions`].
pub(super) fn build_pack_overlay(
    mods: &mods::ModsState,
    stack: &functions::PackStack,
    root: &std::path::Path,
    contributed: Vec<(String, Vec<u8>)>,
) -> Result<PackOverlayData> {
    let files = functions::overlay_files(stack, contributed);
    let hidden = functions::pack_filters(stack);
    let inventory = horizon_mod_package::enabled::EnabledMods::read(root)?;
    let conditions =
        load_conditions::conditions_for_mods(mods, &inventory, Some(&stack.feature_flags))?;
    Ok(PackOverlayData {
        files,
        conditions,
        hidden,
    })
}

impl Game<'_> {
    /// The server's data-pack enchantments, or the local world's registry.
    pub(super) fn item_enchantments(&self) -> &Arc<horizon_client::enchant::Enchantments> {
        self.enchant_registry()
    }
    fn enchant_registry(&self) -> &Arc<horizon_client::enchant::Enchantments> {
        match self.remote.as_ref().and_then(|r| r.enchantments.as_ref()) {
            Some(e) => e,
            None => &self.stations().enchantments,
        }
    }

    pub(super) fn defer_world_entry(&mut self, entry: PendingWorldEntry) -> Result<bool> {
        Ok(self.try_defer_world_entry(entry)?.is_none())
    }

    /// As `defer_world_entry`, handing `entry` back when nothing needs waiting for, so an entry
    /// that carries what it can't rebuild (a replay already read) isn't lost.
    pub(super) fn try_defer_world_entry(
        &mut self,
        entry: PendingWorldEntry,
    ) -> Result<Option<PendingWorldEntry>> {
        // An entry dropped by an error still tells a mod waiting on it (`drop_world_entry`).
        if let Err(error) = self.poll_world_rest() {
            self.drop_world_entry(entry);
            return Err(error);
        }
        if self.rest_loader.is_none() {
            return Ok(Some(entry));
        }
        self.perf.world_opening();
        if self.title.is_none() {
            let saves = match std::env::current_dir() {
                Ok(dir) => dir.join("saves"),
                Err(error) => {
                    self.drop_world_entry(entry);
                    return Err(error.into());
                }
            };
            let title = self
                .new_title(saves)
                .with_user(|| self.options.player_name());
            self.show_title(title);
        }
        self.displace_pending_replay(mod_api::ReplayError::WorldBusy);
        self.pending_entry = Some(entry);
        log::info!("Horizon: world entry waiting for world resources");
        Ok(None)
    }

    pub(super) fn resume_world_entry(&mut self) -> Result<()> {
        // A mod's read replay waiting here is told as failed before the error leaves; other
        // entries stay as they were.
        if let Err(error) = self
            .poll_integrated_start()
            .and_then(|()| self.poll_world_rest())
        {
            self.displace_pending_replay(mod_api::ReplayError::Unavailable);
            return Err(error);
        }
        self.poll_world_creation();
        if self.rest_loader.is_some() {
            return Ok(());
        }
        let on_world_screens = self.title.as_ref().is_some_and(|title| {
            !matches!(
                title.mode,
                horizon_client::title::Mode::Main | horizon_client::title::Mode::Multiplayer(_)
            )
        });
        world_loading::preload_world_data(
            on_world_screens,
            &self.options.resources,
            &self.pack.data_changes,
            &self.pack.assets.registry,
            &self.res.core.item_data,
        );
        if std::mem::take(&mut self.pending_pack_reload) {
            self.reload_packs();
        }
        // Before the entry takes the title, and the answer on it, away.
        self.answer_graphics_api();
        if self.graphics_api_shown() {
            return Ok(());
        }
        match self.pending_entry.take() {
            Some(PendingWorldEntry::Local {
                folder,
                name,
                seed,
                creative,
                create,
                existing_only,
            }) => {
                self.open_world_as(
                    &folder,
                    name.as_deref(),
                    seed,
                    creative,
                    create.as_deref(),
                    existing_only,
                )?;
            }
            Some(PendingWorldEntry::Server {
                address,
                server_name,
                name,
                cookies,
                lan,
                realm,
                quick_play,
            }) => {
                if quick_play {
                    self.connect_quick_play(&address, &name)?;
                } else {
                    self.connect_server_with_options(
                        &address,
                        &name,
                        cookies,
                        lan,
                        realm,
                        server_name.as_deref(),
                    )?;
                }
            }
            Some(PendingWorldEntry::StudioReplay(path)) => {
                let path_str = path.to_string_lossy().to_string();
                if let Err(e) = self.open_studio_replay(&path_str) {
                    log::warn!("Horizon Studio: could not open {path_str}: {e}");
                }
            }
            Some(PendingWorldEntry::PreparedReplay { driver, origin }) => {
                self.open_prepared_replay(*driver, origin);
            }
            None => {}
        }
        Ok(())
    }

    /// `CreateWorldScreen.openCreateWorldScreen`: read the world generation
    /// data the create screen describes, on a worker, then open the screen
    /// (`title.preparing`).
    pub(super) fn poll_world_creation(&mut self) {
        let Some(title) = self.title.as_ref() else {
            return;
        };
        if !title.preparing() {
            return;
        }
        if self.creation_job.is_none() {
            let dir = self.options.resources.join("worldgen");
            let registry = self.pack.assets.registry.clone();
            // The chosen packs' worldgen over the game's own:
            // `applyNewPackConfig` reloads with the new pack config.
            let overrides = title
                .creation_packs()
                .map(|(dir, packs)| {
                    world_loading::creation_worldgen_overrides(
                        dir.as_deref(),
                        &self.options.resources,
                        &packs,
                        self.res.biomes(),
                        &self.pack.additional_data,
                    )
                })
                .unwrap_or_default();
            let data_source = self.pack.data_changes.clone();
            let data_pack_validation_failed =
                horizon_client::lang::get("dataPack.validation.failed");
            let job = horizon_guest_stack::builder()
                .name("world-creation".into())
                .spawn(move || {
                    overrides
                        .validate_fill_layers(&registry)
                        .map_err(|e| format!("{data_pack_validation_failed}: {e}"))?;
                    horizon_client::vanillagen::shared_data_from(
                        &dir,
                        &overrides,
                        &registry,
                        &data_source,
                    )
                    .map(|_| ())
                    .map_err(|e| e.to_string())
                });
            match job {
                Ok(job) => self.creation_job = Some(job),
                Err(error) => {
                    log::warn!("Horizon: world creation worker could not start: {error}");
                    if let Some(title) = self.title.as_mut() {
                        title.finish_preparing();
                        title.failed(format!(
                            "{}: {error}",
                            horizon_client::lang::get("createWorld.preparing")
                        ));
                    }
                }
            }
            return;
        }
        if !self
            .creation_job
            .as_ref()
            .is_none_or(std::thread::JoinHandle::is_finished)
        {
            return;
        }
        let outcome = self.creation_job.take().and_then(|job| job.join().ok());
        if let Some(title) = self.title.as_mut() {
            match outcome {
                Some(Ok(())) => title.finish_preparing(),
                // `applyNewPackConfig`'s failure: back out of the read with
                // the message, the Create screen's options intact.
                outcome => {
                    let e = outcome
                        .and_then(|r| r.err())
                        .unwrap_or_else(|| "the read never ran".to_owned());
                    log::warn!("Horizon: preparing world creation failed: {e}");
                    // Clear the flag first: `failed` sets the error screen
                    // with Create as its back target, which
                    // `finish_preparing` would replace with a fresh world.
                    title.finish_preparing();
                    title.failed(format!(
                        "{}: {e}",
                        horizon_client::lang::get_or(
                            "createWorld.preparing",
                            "Preparing for world creation..."
                        )
                    ));
                }
            }
        }
    }

    pub(super) fn poll_world_rest(&mut self) -> Result<()> {
        if let Some(loader) = &self.rest_loader
            && loader.ready()?
        {
            self.rest_loader
                .take()
                .ok_or("missing world loader")?
                .finish()?;
        }
        Ok(())
    }

    // ---- the world's data packs' content tables ---------------------------

    /// The active item view, with tags and component registries for the
    /// current world's content.
    pub(super) fn items(&self) -> &Items {
        world_items!(self)
    }
    pub(super) fn world_movement(
        &self,
    ) -> &horizon_world::movement_properties::BoundMovementProperties {
        world_movement!(self)
    }
    pub(super) fn world_climbing(&self) -> &horizon_world::climbing::ClimbingRegistry {
        world_climbing!(self)
    }
    pub(super) fn build_motion_tables(
        &self,
        items: &Items,
    ) -> Result<(
        horizon_world::movement_properties::BoundMovementProperties,
        horizon_world::climbing::ClimbingRegistry,
    )> {
        Ok(motion_tables(
            &self.pack.assets.registry,
            &self.motion.blocks,
            &horizon_client::motion::trapdoor_blocks(self.res.facts()),
            items,
        )?)
    }
    pub(super) fn set_server_items(&mut self, items: Option<Arc<Items>>) {
        self.server_motion =
            items
                .as_deref()
                .and_then(|items| match self.build_motion_tables(items) {
                    Ok((movement, climbing)) => Some(ServerMotionTables { movement, climbing }),
                    Err(error) => {
                        log::warn!("Horizon: failed to rebind server motion tables: {error}");
                        None
                    }
                });
        self.server_items = items;
    }
    pub(super) fn mob_suffocation(&self) -> &horizon_world::suffocation::SuffocationRegistry {
        self.world_tables
            .as_ref()
            .map_or_else(|| self.res.suffocation(), |t| &t.suffocation)
    }
    /// The world's entity type tags, its data packs' over the game's own; None without
    /// packs, or when their entity type tags didn't load: the game's own
    /// (`MobData::entity_tags`).
    pub(in crate::game) fn world_entity_tags(
        &self,
    ) -> Option<&HashMap<String, std::collections::HashSet<String>>> {
        self.world_tables
            .as_ref()
            .and_then(|t| t.pack_tags.get("entity_type"))
    }
    /// The entity type tags `EntityType.is` reads in this world.
    pub(in crate::game) fn entity_type_tags(
        &self,
    ) -> &HashMap<String, std::collections::HashSet<String>> {
        self.world_entity_tags()
            .unwrap_or(&self.res.mob_data().entity_tags)
    }
    /// `EntityType.is(TagKey)` by type name: the tag this world plays with.
    /// A remote client answers from the tags its server sent (installed in
    /// `server_items`), as `is_redirectable_type`; otherwise the world's
    /// data packs' tags over the game's own.
    pub(in crate::game) fn entity_type_is(&self, tag: &str, type_name: &str) -> bool {
        if let Some(items) = &self.server_items {
            return items.entity_type_in_tag(tag, type_name);
        }
        self.entity_type_tags()
            .get(tag)
            .is_some_and(|members| members.contains(type_name))
    }
    /// `LivingEntity.canBreatheUnderwater` for a player (`Player` doesn't override it):
    /// `minecraft:player` in the world's `#can_breathe_under_water`. Vanilla's tag doesn't
    /// list it; a data pack can add it.
    pub(in crate::game) fn player_breathes_under_water(&self) -> bool {
        self.entity_type_tags()
            .get(horizon_client::mobs::ai::CAN_BREATHE_UNDER_WATER)
            .is_some_and(|members| members.contains("minecraft:player"))
    }
    /// `EntityType.is(CANNOT_BE_DISMOUNTED_BY_ITEM_USAGE)` for a player: a
    /// kinetic spear's stab does not dismount it. Vanilla's tag doesn't list
    /// `minecraft:player`; a data pack can add it.
    pub(in crate::game) fn player_cannot_be_dismounted_by_item_usage(&self) -> bool {
        self.entity_type_tags()
            .get("minecraft:cannot_be_dismounted_by_item_usage")
            .is_some_and(|members| members.contains("minecraft:player"))
    }
    pub(super) fn recipes(&self) -> &Recipes {
        match &self.world_tables {
            Some(t) => &t.recipes,
            None => self.synced_recipes().unwrap_or_else(|| self.res.recipes()),
        }
    }
    pub(super) fn stations(&self) -> &horizon_client::stations::StationData {
        match &self.world_tables {
            Some(t) => &t.stations,
            None => self.res.stations(),
        }
    }
    pub(super) fn active_providers(&self) -> &Providers {
        match &self.world_tables {
            Some(t) => &t.providers,
            None => self.res.providers(),
        }
    }
    /// The active painting variants and `#minecraft:placeable` tag: the
    /// connected server's synced table when present, otherwise the world's
    /// tables, falling back to the prepared vanilla table.
    pub(super) fn painting_variants(&self) -> &paintings::PaintingVariants {
        if let Some(v) = self
            .remote
            .as_ref()
            .and_then(|r| r.painting_variants.as_ref())
        {
            return v;
        }
        self.world_tables
            .as_ref()
            .map_or(&self.painting_variants, |t| &t.painting_variants)
    }

    /// What the chunk and far-terrain workers mesh with: the pack's context,
    /// over the world's biomes when it has its own.
    pub(super) fn worker_context(&self) -> Arc<WorkerContext> {
        match &self.world_biomes {
            Some(table) => self.pack.context_with(table.clone()),
            None => self.pack.context.clone(),
        }
    }
    pub(super) fn pack_files(&self) -> horizon_world::loot::PackOverlay<'_> {
        pack_files(&self.world_tables)
    }
    /// Stage the world's content tables at world open and on `/reload`.
    /// A fresh world with the startup inputs can share their static data.
    pub(super) fn stage_world_tables(
        &mut self,
        stack: &functions::PackStack,
        reload: bool,
        root: &std::path::Path,
    ) -> Result<(
        Option<Arc<WorldTables>>,
        horizon_client::health::HealthResources,
        Option<mod_api::DatapackRegistrySet>,
    )> {
        let phase = self.mod_phase.clone();
        let _reload = phase
            .reloading()
            .expect("server tables on their owning thread");
        // The ask of this load, both here and on `/reload`: a native mod
        // recomputes the pack files it contributes every time.
        let mut contributed = Vec::new();
        self.native_data_pack_files(&mut contributed);
        let has_native_files = !contributed.is_empty();
        let PackOverlayData {
            files,
            conditions,
            hidden: filters,
        } = horizon_client::spans::startup::time("wt.overlay", || {
            build_pack_overlay(&self.mods, stack, root, contributed)
        })?;
        let overlay = horizon_world::loot::PackOverlay {
            conditions: &conditions,
            files: &files,
            hidden: &filters,
        };
        let mut data_map_types: Vec<_> = transformables::map_type(&overlay).into_iter().collect();
        data_map_types.extend(block_transform_appenders::map_type(&overlay));
        self.native_data_map_types(&mut data_map_types);
        let base = if reload {
            &self.health_resources
        } else {
            &self.res.motion().health
        };
        let health = horizon_client::spans::startup::time("wt.health", || {
            base.with_packs(root, &overlay, reload)
        })?;
        let shared = self.res.rest.get().filter(|rest| {
            let inputs = &rest.table_inputs;
            !reload
                && !has_native_files
                && stack.builtin.is_some()
                && stack.enabled_packs().next().is_none()
                && !conditions.has_registered()
                && inputs.root == root
                && inputs.content.same_generation(stack.content.source())
                && inputs.conditions == conditions
                && inputs
                    .registry
                    .same_installation(&self.pack.assets.registry)
        });
        // Reading items calls no mod code, so a code mod's server shares them
        // too. The tables built from recipes are read again when a mod decodes
        // recipes, answers their ingredients or adds to what they hold.
        let mods_shape_recipes = mods_shape_recipe_tables();
        let (items, bindings_match) = startup::time("world.items", || -> Result<_> {
            let mut items = if let Some(rest) = shared {
                (*rest.items).clone()
            } else {
                Items::load_with_enchantments(
                    root,
                    &self.pack.assets.registry,
                    self.res.facts(),
                    &overlay,
                    self.res.item_defaults(),
                    self.world_tables
                        .as_ref()
                        .filter(|_| reload)
                        .map(|tables| tables.items.enchantments.as_ref()),
                )?
            };
            class_tags::install(&mut items, self.res.facts());
            api_values::resolve_enchantment_registry(&items)?;
            let names_match =
                shared.is_some() && same_component_damage_registry(&items, &health.damage);
            let tags_match =
                shared.is_some() && same_enchantment_damage_tags(&items, &health.damage);
            // Bind the world-specific catalog. Equal bindings can share the
            // startup snapshots.
            if !tags_match {
                Arc::make_mut(&mut items.enchantments).bind_damage_catalog(&health.damage);
            }
            if !names_match {
                items.bind_component_damage_catalog(&health.damage);
            }
            Ok((items, names_match && tags_match))
        })?;
        // The block state tables need only the items' block tags: they are built beside the
        // registries' binding, and their errors are still reported where they were built before.
        let registry = &self.pack.assets.registry;
        let blocks = &self.motion.blocks;
        let trapdoors = horizon_client::motion::trapdoor_blocks(self.res.facts());
        let collision = self.res.core.collision.clone();
        let threads = self.res.threads();
        let ((motion, suffocation), bound) = run_beside(
            threads,
            || {
                startup::time("world.block_state_tables", || {
                    let motion = motion_tables(registry, blocks, &trapdoors, &items);
                    let causes_suffocation = items
                        .block_tags
                        .get("minecraft:causes_suffocation")
                        .into_iter()
                        .flatten()
                        .cloned()
                        .collect();
                    let suffocation =
                        horizon_client::mobs::suffocation::bind(collision, &causes_suffocation);
                    (motion, suffocation)
                })
            },
            || -> Result<_> {
                Ok(match self.world_tables.as_ref().filter(|_| reload) {
                    Some(tables) => tables.bound.clone(),
                    None => Arc::new(horizon_client::spans::startup::time(
                        "wt.bind_registries",
                        || {
                            let content = stack.content.source();
                            self.bind_world_registries(
                                root,
                                &overlay,
                                content,
                                &items,
                                &health.damage,
                            )
                        },
                    )?),
                })
            },
        );
        let bound = bound?;
        let (recipes, stations, reload_sources) = if let Some(rest) = shared
            && bindings_match
            && !mods_shape_recipes
            && !rest.table_inputs.mods_shape_recipes
            && !rest.table_inputs.recipes_use_class_tags
        {
            (rest.recipes.clone(), rest.stations.clone(), None)
        } else {
            // Hold the recipe files while all three readers use them.
            let _recipe_files =
                horizon_client::json_folder::read(&root.join("data/minecraft/recipe"));
            let sources = startup::time("world.recipe_sources", || {
                if reload {
                    lan::sync::prepare_server_sources(root, &self.res.core.item_data, &overlay)
                } else {
                    lan::sync::load_sources(
                        root,
                        &self.res.core.item_data,
                        self.options.execution_role.data_load_origin(),
                        &overlay,
                    )
                }
            })?;
            let recipes = startup::time("world.recipes", || {
                Recipes::from_resolved(root, &items, &overlay, &sources)
            })?;
            let mut stations = startup::time("world.stations", || {
                horizon_client::stations::StationData::from_sources(
                    root,
                    &items,
                    &overlay,
                    self.res.item_defaults(),
                    (&sources, &recipes),
                )
            });
            self.prepare_professions(&items, &mut stations, root, &overlay)?;
            (
                Arc::new(recipes),
                Arc::new(stations),
                reload.then_some(sources),
            )
        };
        // The world's loaded datapack registries are a mod-declared registry's
        // authority for the data maps' id checks, as the command ids are for
        // the registries they list.
        // Resolve membership against the very generation that will be published.
        // In particular, generation exhaustion refuses preparation before any state changes.
        let registries_step = horizon_client::spans::startup::step("wt.datapack_registries");
        let mut datapack_candidate = self.datapack_candidate(stack, &conditions)?;
        if let Some(candidate) = &mut datapack_candidate {
            native_registry_entries::bind_datapack_tags(root, &overlay, candidate)?;
        }
        let datapack_registries = datapack_candidate
            .map(
                |candidate| match self.mods.datapack_registries.as_ref().filter(|_| reload) {
                    Some(old) => old
                        .reload(candidate)
                        .map_err(|error| format!("datapack registry reload: {error:?}")),
                    None => Ok(mod_api::DatapackRegistrySet::first(
                        candidate,
                        horizon_client::datapack_net::next_session(),
                    )),
                },
            )
            .transpose()?;
        drop(registries_step);
        let _rest_step = horizon_client::spans::startup::step("wt.tail");
        let received = horizon_client::datapack_net::received();
        let datapack_set = if self.is_logical_server() {
            datapack_registries.as_ref()
        } else {
            received.as_deref()
        };
        let registries = native_data_maps::WorldRegistries::new(
            self.ui
                .registries
                .by_registry
                .iter()
                .map(|(registry, entries)| (registry.as_str(), entries.ids.as_slice())),
            datapack_set,
            &items,
            root,
            &overlay,
        );
        let (movement, climbing) = motion?;
        let suffocation = suffocation?;
        // A registry whose pack tags don't load keeps the game's own tags
        // (`in_tag` falls back to them), rather than matching no tag at all.
        let pack_tags: HashMap<_, _> = WorldTables::PACK_TAG_REGISTRIES
            .into_iter()
            .chain(horizon_client::neoforge_mob_maps::MAPS.map(|definition| definition.directory))
            .filter(|directory| *directory != "item")
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .filter_map(|registry| {
                match horizon_client::items::load_tags(root, registry, &overlay) {
                    Ok(tags) => Some((registry, tags)),
                    Err(e) => {
                        log::warn!("Horizon: the world's {registry} tags are not applied: {e}");
                        None
                    }
                }
            })
            .collect();
        // Items already decoded the root's command export. Block-state-only
        // command metadata is not the registry universe, and professions and
        // biomes belong to the live world candidate rather than that export.
        for registry in ["minecraft:sound_event", "minecraft:game_event"] {
            if items.component_registry.ids(registry).is_empty() {
                return Err(format!(
                    "builtin data maps require {registry} in command-registries.json"
                )
                .into());
            }
        }
        let builtin = neoforge_mob_maps::load(
            &overlay,
            |directory| {
                if directory == "item" {
                    Some(&items.item_tags)
                } else {
                    pack_tags.get(directory)
                }
            },
            |registry, id| match registry {
                "minecraft:item" => items.items.contains_key(id),
                "minecraft:villager_profession" => stations.professions.resolve(id).is_some(),
                "minecraft:worldgen/biome" => self
                    .world_biomes
                    .as_ref()
                    .unwrap_or_else(|| self.res.biomes())
                    .contains(id),
                "minecraft:entity_type" => {
                    self.res.mob_types().contains_key(id)
                        || items
                            .component_registry
                            .ids(registry)
                            .binary_search_by(|known| known.as_str().cmp(id))
                            .is_ok()
                }
                _ => items
                    .component_registry
                    .ids(registry)
                    .binary_search_by(|known| known.as_str().cmp(id))
                    .is_ok(),
            },
            self.bind_villager_types(pack_tags.get("worldgen/biome"))?,
        )?;
        let sounds = items.component_registry.ids("minecraft:sound_event");
        let data_maps = native_data_maps::DataMaps::load(&data_map_types, &overlay, &registries)
            .with_builtins(builtin)
            .bind_transformables(&self.pack.assets.registry, &bound.files, |sound| {
                sounds.iter().any(|known| known == sound)
            })
            .bind_block_transform_appenders(&self.pack.assets.registry, &bound.files, |sound| {
                sounds.iter().any(|known| known == sound)
            })
            .prepare_sync()?
            .with_biome_keys(mod_api::__private::BiomeKeys::new(
                horizon_client::datapack_net::next_session(),
                self.world_biomes
                    .as_ref()
                    .unwrap_or_else(|| self.res.biomes())
                    .registry_order(),
            ));
        // The startup `rest.providers` load carries no content overlay, so it
        // cannot be shared here: a content-only mod's provider override would
        // be missed on a first open yet applied on `/reload`. Load with this
        // world's overlay on both paths.
        let providers = startup::time("world.providers", || {
            Providers::load_with_overlay(root, &overlay)
        });
        drop(registries);
        // Nor do the startup variants: a content mod's would be missing until `/reload`.
        let painting_variants = paintings::PaintingVariants::load_with_overlay(root, &overlay);
        // The variant registries are the server's, frozen when it starts: a `/reload` keeps
        // their entries. Their biome tags refresh only when the staged tables install
        // (`install_world_tables`), so a reload a later validation step refuses leaves the
        // live registries (the same `Arc` the structure finalizers hold) on the old tags.
        let spawn_registries = match self.world_tables.as_ref().filter(|_| reload) {
            Some(tables) => tables.spawn_registries.clone(),
            None => Arc::new(horizon_client::mobs::finalize::SpawnRegistries::load_with(
                root,
                &overlay,
                pack_tags
                    .get("worldgen/structure")
                    .unwrap_or(&HashMap::new()),
                pack_tags.get("worldgen/biome").unwrap_or(&HashMap::new()),
            )),
        };
        // After the variant load: filtering its entries records condition errors.
        conditions.check_errors()?;
        Ok((
            Some(Arc::new(WorldTables {
                bound,
                conditions,
                movement,
                climbing,
                suffocation,
                files,
                filters,
                items: Arc::new(items),
                recipes,
                stations,
                providers,
                reload_sources,
                data_maps,
                pack_tags,
                painting_variants,
                spawn_registries,
            })),
            health,
            datapack_registries,
        ))
    }
    /// The entries of the mods' datapack registries in the winning pack files: decoded with
    /// each registry's schema and checked as one candidate, so a bad entry fails the load
    /// before any table is published. `None` when no mod declared a registry: nothing is
    /// scanned. A file whose `neoforge:conditions` fail is absent; the key is dropped before
    /// the schema sees the file.
    fn datapack_candidate(
        &self,
        stack: &functions::PackStack,
        conditions: &horizon_world::conditions::LoadConditions,
    ) -> Result<Option<mod_api::DatapackCandidate>> {
        let declarations = mod_api::__private::datapack_registry_declarations();
        if declarations.is_empty() {
            return Ok(None);
        }
        let keys: Vec<(&str, &str)> = declarations
            .iter()
            .filter_map(|declaration| declaration.key.split_once(':'))
            .collect();
        // The content overlay's layers, lowest priority first, as the content
        // tables read them: the packs below the built-in pack (with the
        // built-in pack on their shared paths), the passive content, then the
        // packs above it.
        let (base, above) = stack.overlay_layers();
        let packs: Vec<_> = base.into_iter().chain(above).collect();
        let files: Vec<_> = horizon_client::datapack::registry_files(
            &packs,
            &keys,
            !conditions.has_registered(),
            |path, pack, bytes| {
                !super::condition_reload_state::registry_versions(
                    vec![(pack.to_owned(), bytes.to_vec())],
                    conditions,
                    path,
                )
                .is_empty()
            },
        )
        .map_err(|error| {
            format!(
                "datapack registry {} entry {} (pack {}, file {}): {:?}",
                error.registry, error.entry, error.pack, error.file, error.reason
            )
        })?
        .into_iter()
        .collect();
        mod_api::DatapackCandidate::build(&declarations, &files)
            .map(Some)
            .map_err(|error| {
                format!(
                    "datapack registry {} entry {} (pack {}, file {}): {:?}",
                    error.registry, error.entry, error.pack, error.file, error.reason
                )
                .into()
            })
    }
    /// A world open's tables, and the first generation of the registries the mods declared.
    pub(super) fn open_world_tables(
        &mut self,
        stack: &functions::PackStack,
        root: &std::path::Path,
    ) -> Result<()> {
        // A new world load: a saved base clamped into its bounds warns again (arismoko/horizon#3728).
        horizon_client::living_attributes::LOAD_CLAMPS.begin_load();
        let (tables, health, registries) = self.stage_world_tables(stack, false, root)?;
        if let Some(tables) = &tables {
            tables.bound.spawners.publish();
            tables.bound.sulfur.publish();
            self.res.block_entity_render().bind_pot_patterns(
                self.res.item_defaults().entries(),
                tables.bound.files.entries("decorated_pot_pattern"),
            );
        }
        self.test_timelines.clear();
        self.sky_darken_memo.set(None);
        self.world_tables = tables;
        self.publish_world_stations();
        self.health_resources = health;
        self.mods.datapack_registries = registries.map(Arc::new);
        self.data_map_registries = self
            .world_tables
            .as_ref()
            .map_or_else(Vec::new, |t| t.data_maps.registries());
        self.install_block_maps();
        self.install_profession_save_snapshots();
        self.share_mob_maps();
        self.share_biome_keys();
        if self.options.execution_role.is_logical_server()
            && let Some(registries) = self.spawn_registry_snapshot()
        {
            registries.install_sounds();
        }
        horizon_client::datapack_net::serve(self.mods.datapack_registries.clone());
        horizon_client::data_maps_net::serve(
            self.world_tables
                .as_ref()
                .and_then(|t| t.data_maps.publication.clone()),
        );
        Ok(())
    }
    /// Sends each joined Horizon client the snapshot of the set just published, built from the
    /// offer owned by its connection. A refused replacement ends that connection with its reason.
    fn send_datapack_snapshots(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        for guest in host
            .hub
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_online() && g.brand == "horizon")
        {
            horizon_client::datapack_net::reload_connection(&guest.sender);
        }
    }
    /// Sends each joined Horizon client the synced data maps just published on reload.
    fn send_data_map_snapshots(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        for guest in host
            .hub
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_online())
        {
            horizon_client::data_maps_net::reload_connection(
                &guest.sender,
                guest.brand == "horizon",
            );
        }
    }
    /// Reload the content tables with the world's packs, as
    /// `/reload` reloads a server's (`ReloadableServerResources`).
    /// Publish tables before function admission, leaving advancement rewards queued
    /// until the reload's new function store is available.
    pub(super) fn install_world_tables(&mut self, prepared: PreparedWorldReload) {
        let PreparedWorldReload {
            structure_spawns,
            tables,
            advancements,
            health,
            parts,
            wire,
            datapack_registries,
        } = prepared;
        lan::sync::forget_server_sources();
        if let Some(tables) = &tables
            && let Some(sources) = &tables.reload_sources
        {
            let overlay = horizon_world::loot::PackOverlay {
                conditions: &tables.conditions,
                files: &tables.files,
                hidden: &tables.filters,
            };
            lan::sync::install_server_sources(
                &self.options.resources,
                &self.res.core.item_data,
                &overlay,
                sources.clone(),
            );
        }
        self.mods.datapack_registries = datapack_registries.map(Arc::new);
        self.health_resources = health;
        // The reload succeeded: now the kept variant registries take its biome tags,
        // for the game's finalizers and the structures' alike (the same `Arc`).
        if let Some(tables) = &tables {
            tables.spawn_registries.refresh_biome_tags(
                tables
                    .pack_tags
                    .get("worldgen/biome")
                    .unwrap_or(&std::collections::HashMap::new()),
            );
        }
        self.world_tables = tables;
        self.publish_world_stations();
        self.data_map_registries = self
            .world_tables
            .as_ref()
            .map_or_else(Vec::new, |t| t.data_maps.registries());
        self.install_block_maps();
        self.install_profession_save_snapshots();
        self.share_mob_maps();
        self.share_biome_keys();
        self.world.pois.clear();
        for world in self.levels.parked_worlds() {
            world.pois.clear();
        }
        horizon_client::datapack_net::serve(self.mods.datapack_registries.clone());
        self.send_datapack_snapshots();
        horizon_client::data_maps_net::serve(
            self.world_tables
                .as_ref()
                .and_then(|t| t.data_maps.publication.clone()),
        );
        self.send_data_map_snapshots();
        self.refresh_recipe_property_context();
        self.structure_spawns = structure_spawns;
        self.set_server_items(None);
        self.refresh_infiniburn();
        self.install_parts(parts);
        self.invalidate_tagged_shader_ids();
        self.damage_tag_generation = self.damage_tag_generation.wrapping_add(1);
        self.forget_book();
        horizon_client::structure_blocks::forget_loot_data();
        self.load_server_loot();
        self.sync_loot_table_ids();
        // Before the players are sent the reloaded data below.
        self.sync_recipe_content();
        // PlayerList.reloadResources: the tags and recipes go to the players
        // and their advancements reload. The synchronized registries (the
        // dialogs, and the commands' ids of them) stay the hub's.
        lan::sync::install_wire_reload(
            &self.options.resources,
            &self.res.core.item_data,
            &self.pack_files(),
            wire.clone(),
        );
        // Before the hub drops the unknown ones.
        self.warn_unknown_advancements(&advancements);
        self.warn_guests_unknown_advancements(&advancements);
        if self.lan.is_some()
            && let Some(sync) = wire
        {
            self.with_advancement_hub(|hub, owners| hub.reload_resources(sync, owners));
        }
        self.adv.tree = advancements;
        self.sync_advancement_registries();
        self.adv.reset_tree();
        self.announce_data_bound(mod_api::TagsUpdateCause::ServerDataLoad { reload: true });
        self.announce_loot_tables_all_loaded(true);
        self.resolve_enchantment_answers();
        self.resolve_enchant_particles();
        self.announce_data_maps_updated(mod_api::DataMapsUpdateCause::ServerReload);
        self.build_screen();
    }

    pub(in crate::game) fn join_world_rest(&mut self) -> Result<()> {
        if self.rest_loader.is_some() {
            let waited = Instant::now();
            log::info!("Horizon: waiting for world resources");
            while self.rest_loader.is_some() {
                self.poll_world_rest()?;
                if self.rest_loader.is_some() {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            log::info!(
                "Horizon: world resources joined after {} ms",
                waited.elapsed().as_millis()
            );
        }
        if self.res.rest.get().is_none() {
            return Err("world resources are unavailable".into());
        }
        Ok(())
    }
}

impl Game<'_> {
    pub(super) fn active_enchantment_definitions(&self) -> &horizon_client::enchant::Enchantments {
        self.enchant_registry()
    }
    /// The host's synchronized loom choices and textures, otherwise the local table.
    pub(super) fn active_banners(&self) -> &horizon_client::banner::Banners {
        match self.remote.as_ref().and_then(|r| r.banners.as_ref()) {
            Some(b) => b,
            None => &self.stations().banners,
        }
    }
    /// Build and publish one server snapshot for this world load or reload.
    pub(super) fn load_server_loot(&mut self) {
        self.set_server_items(None);
        let overlay = pack_files(&self.world_tables);
        let load = || {
            horizon_world::loot::LootData::load_with_registries(
                &self.options.resources,
                &overlay,
                self.res.item_defaults(),
                Some(self.health_resources.damage.clone()),
                self.world_tables
                    .as_ref()
                    .map(|tables| tables.items.enchantments.definitions()),
            )
        };
        let loot = if mod_api::__private::mods().is_empty() {
            horizon_client::structure_blocks::world_loot_data_with(
                &self.options.resources,
                &overlay,
                self.res.item_defaults(),
                load,
            )
        } else {
            match load() {
                Ok(mut loot) => {
                    let context = match lan::sync::server_data_load(
                        &self.options.resources,
                        &self.res.core.item_data,
                    ) {
                        Ok(context) => context,
                        Err(error) => {
                            log::warn!("Horizon: server loot inventory unavailable: {error}");
                            self.server_loot.set(None);
                            return;
                        }
                    };
                    if let Err(error) = loot.apply_native_table_loads(&context) {
                        log::warn!("Horizon: native loot tables refused: {error}");
                        self.server_loot.set(None);
                        return;
                    }
                    Some(Arc::new(loot))
                }
                Err(e) => {
                    log::warn!("Horizon: server loot tables unavailable: {e}");
                    None
                }
            }
        };
        if let Some(loot) = &loot {
            loot.warn_faulty_tables();
            self.sync_loot_enchantment_answers(loot);
            self.items().set_loot_data(loot);
        }
        // The items roll block drops with their own copy of the modifiers, so they need the
        // bound conditions without a code mod too.
        if let Some(loot) = &loot
            && (!mod_api::__private::mods().is_empty()
                || !loot.global_loot_modifiers().entries().is_empty())
        {
            let mut items = self.items().clone();
            items.set_loot_tables(loot.tables().clone());
            items.set_global_loot_modifiers(loot.global_loot_modifiers().clone());
            self.set_server_items(Some(Arc::new(items)));
        }
        self.server_loot.set(loot);
    }

    pub(super) fn prepare_parts(&self, items: &Items) -> Result<PreparedParts> {
        let registry = &self.pack.assets.registry;
        let block_tags = &items.block_tags;
        let tags = self.block_tag_sets(items);
        let parts = mod_api::__private::prepare_parts(
            block_tags,
            &items.item_tags,
            mod_api::__private::KnownIds {
                block: &|id| registry.default_state(id).is_some(),
                item: &|id| items.items.contains_key(id),
            },
        )
        .map_err(|refused| match refused {
            mod_api::__private::ResolvePartsError::ItemKeys(errors) => format!(
                "Mod item keys refused:\n{}",
                errors
                    .into_iter()
                    .map(|e| format!("mod {} requested unknown item {}", e.mod_id, e.id))
                    .collect::<Vec<_>>()
                    .join("\n")
            ),
            mod_api::__private::ResolvePartsError::Parts(errors) => {
                format!("Mod parts refused:\n{}", errors.join("\n"))
            }
            _ => "Mod parts refused".to_owned(),
        })?;
        let block_states = api_values::prepare_block_states(registry)?;
        let cauldrons = self.prepare_cauldron_interactions(items)?;
        Ok(PreparedParts {
            cauldrons,
            block_states,
            tags,
            parts,
        })
    }
    /// Reload the content tables with the world's packs, as
    /// `/reload` reloads a server's (`ReloadableServerResources`).
    pub(super) fn prepare_world_reload(
        &mut self,
        stack: &functions::PackStack,
        root: &std::path::Path,
    ) -> Result<PreparedWorldReload> {
        let (tables, health, datapack_registries) = self.stage_world_tables(stack, true, root)?;
        let items = tables
            .as_ref()
            .map_or_else(|| self.res.items(), |tables| &tables.items);
        let parts = self.prepare_parts(items)?;
        let overlay = pack_files(&tables);
        let kept = self
            .lan
            .as_ref()
            .map(|host| host.hub.lan.shared.sync())
            .or_else(lan::sync::cached_reload_sync);
        let wire = if let Some(kept) = kept {
            let sources = match tables
                .as_ref()
                .and_then(|tables| tables.reload_sources.clone())
            {
                Some(sources) => sources,
                None => {
                    lan::sync::prepare_server_sources(root, &self.res.core.item_data, &overlay)?
                }
            };
            Some(
                lan::sync::prepare_wire_reload(
                    root,
                    &self.res.core.item_data,
                    &overlay,
                    &kept,
                    &sources,
                )
                .map_err(|error| format!("wire reload: {error}"))?,
            )
        } else {
            None
        };
        let advancements = Arc::new(horizon_client::advancements::Tree::load_with(
            &root.join("data"),
            &overlay,
        ));
        overlay.conditions.check_errors()?;
        Ok(PreparedWorldReload {
            advancements,
            structure_spawns: horizon_client::mobs::spawn_selection::StructureSpawns::load(root),
            tables,
            health,
            parts,
            wire,
            datapack_registries,
        })
    }

    /// Prepare and install scoped parts without snapshotting enchantment answers or particles
    /// yet (for paths that publish received tags and fire `tags_updated` first).
    pub(super) fn bind_parts(&self) -> Result<()> {
        let prepared = self.prepare_parts(self.items())?;
        self.install_parts(prepared);
        Ok(())
    }

    /// Resolve the mods' parts against the tags this game plays with (`/reload` again): mods
    /// that attach parts to a block or item it doesn't have are an error.
    #[cfg(any(test, feature = "mob-tick-bench", feature = "commands-bench"))]
    pub(super) fn resolve_parts(&self) -> Result<()> {
        self.bind_parts()?;
        self.resolve_enchantment_answers();
        self.resolve_enchant_particles();
        Ok(())
    }
    /// Ask the parts of each block `isPathfindable` once per state and type, and install
    /// resolved parts. A server also publishes its parts for its world generation.
    pub(super) fn install_parts(&self, prepared: PreparedParts) {
        cauldron_interactions::install(prepared.cauldrons);
        if self.is_logical_server() {
            self.share_biome_keys();
            native_worldgen_parts::publish(
                prepared.parts.as_ref(),
                &prepared.block_states,
                &self.pack.assets.registry,
                Arc::new(prepared.tags.clone()),
            );
        }
        api_values::install_block_states(prepared.block_states);
        native_world_read::install_block_tags(prepared.tags);
        mod_api::__private::install_resolved_parts(prepared.parts);
        self.resolve_block_paths();
        self.resolve_piston_reactions();
    }
    pub(super) fn resolve_block_paths(&self) {
        use horizon_client::mobs::data::PartAnswers;
        use mod_api::{HookId, PathComputationType};
        let data = self.res.mob_data();
        let pathfindable =
            Self::resolve_per_state(HookId::IsPathfindable, data.states.len(), |state| {
                PathComputationType::ALL
                    .into_iter()
                    .filter(|&kind| {
                        let mut pathfindable = data.block_pathfindable(state, kind);
                        self.native_is_pathfindable(state, kind, &mut pathfindable);
                        pathfindable
                    })
                    .fold(0, |bits, kind| bits | PartAnswers::pathfindable_bit(kind))
            });
        data.resolve_parts(
            self.res.facts(),
            &PartAnswers {
                pathfindable: pathfindable.as_deref(),
            },
        );
    }
}

#[cfg(test)]
#[path = "world_entry/tests.rs"]
mod tests;

#[cfg(test)]
mod recipe_table_sharing_tests {
    struct Quiet;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Quiet {}
    struct Professions;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Professions {
        fn register_villager_professions(
            &self,
            _: &mod_api::RegistrationContext,
            _: &mut mod_api::RegisterVillagerProfessionsEvent<'_>,
        ) {
        }
    }

    #[test]
    fn only_a_mod_that_shapes_recipes_keeps_a_world_from_the_startup_tables() {
        let shapes = super::mods_shape_recipe_tables;
        let quiet = vec![mod_api::ModEntry::new("quiet", Box::new(Quiet))];
        mod_platform::testing::with_mods(quiet.into(), || assert!(!shapes()));
        let professions = vec![mod_api::ModEntry::new("jobs", Box::new(Professions))];
        mod_platform::testing::with_mods(professions.into(), || assert!(shapes()));
        mod_platform::testing::with_recipe_types(&["test:kind"], || assert!(shapes()));
    }
}
