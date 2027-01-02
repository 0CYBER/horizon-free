// Datapack discovery, loading, admission, registry syncing, and schedule persistence.

impl Game<'_> {
    // ---- loading -----------------------------------------------------------

    /// The selection a pack load starts from: `/reload`'s is the one the server runs with
    /// (`ReloadCommand.discoverNewPacks` reads `worldData.getDataConfiguration()`), a world
    /// open's is the world's saved one (level.dat's `DataPacks`). An older Horizon's
    /// `datapacks.json` stands for either while it is there.
    fn saved_pack_selection(&self, mode: PackLoad) -> Option<datapack::Selection> {
        if mode == PackLoad::Reload && self.fns.loaded {
            datapack::legacy_selection(&self.world_root).or_else(|| self.level.data_packs.clone())
        } else {
            horizon_client::save::data_pack_selection(&self.world_root)
        }
    }
    /// Discover and load the data packs of the world (once, or on `/reload`).
    pub(super) fn ensure_datapacks(&mut self) {
        if self.fns.loaded || self.world_root.as_os_str().is_empty() {
            return;
        }
        let _ = self.reload_datapacks(false, &self.level.enabled_features.clone());
    }
    /// Loads the opened world's data packs, reading all of their files now.
    pub(super) fn open_world_datapacks(
        &mut self,
        enabled_features: &[String],
    ) -> Result<PackStack, ReloadStageError> {
        self.open_world_datapacks_with(enabled_features, None)
    }
    /// Loads the opened world's data packs. `prepared`: the built-in pack's registry files, when
    /// they were read ahead.
    pub(super) fn open_world_datapacks_with(
        &mut self,
        enabled_features: &[String],
        prepared: Option<PreparedFiles>,
    ) -> Result<PackStack, ReloadStageError> {
        // Function admission parses commands immediately, including block arguments.
        // Populate static registries on first open; admission synchronizes pack IDs.
        horizon_client::spans::startup::time("dp.registries", || self.build_registries());
        self.load_datapacks(enabled_features, PackLoad::OpenWorld, prepared)
            .inspect_err(|error| {
                if let ReloadStageError::DataSource(reason) = error {
                    log::error!("{reason}");
                    log::warn!(
                        "Failed to load datapacks, can't proceed with server load. You can either fix your datapacks or reset to vanilla with --safeMode"
                    );
                }
            })
    }

    pub(super) fn reload_datapacks(
        &mut self,
        run_load: bool,
        enabled_features: &[String],
    ) -> Result<PackStack, ReloadStageError> {
        let mode = if run_load {
            PackLoad::Reload
        } else {
            PackLoad::LibraryOnly
        };
        self.load_datapacks(enabled_features, mode, None)
    }

    /// `ServerFunctionLibrary.reload`: the world's registry and tags must be
    /// available to the command compilation context before functions load.
    fn load_datapacks(
        &mut self,
        enabled_features: &[String],
        mode: PackLoad,
        prepared: Option<PreparedFiles>,
    ) -> Result<PackStack, ReloadStageError> {
        let jars_step = horizon_client::spans::startup::step("dp.check_jars");
        horizon_client::mod_content::check_jars(
            &self.options.resources,
            &horizon_client::logging::game_home().join("jars"),
            self.options.mods.jar_side,
        )
        .map_err(|error| {
            ReloadStageError::OriginalJars(
                crate::game::api_values::TryIntoApi::try_into_api(&error).unwrap(),
            )
        })?;
        drop(jars_step);
        let inventory_step = horizon_client::spans::startup::step("dp.inventory");
        let next_root = self
            .stage_condition_inventory(enabled_features)
            .map_err(|error| ReloadStageError::DataSource(error.to_string()))?;
        let resources = next_root
            .as_ref()
            .map_or(self.options.resources.as_path(), |root| root.prepared())
            .to_path_buf();
        let data = next_root
            .as_ref()
            .map_or(&self.pack.data_source, |root| root.data());
        let changes = next_root
            .as_ref()
            .map_or(&self.pack.data_changes, |root| root.data_changes());
        let additional = super::pack_finders::data_packs(&self.mods);
        let saved = self.saved_pack_selection(mode);
        // A `/reload` keeps the built-in pack as the server has it; a world open takes it
        // from the world's selection.
        let reload = mode == PackLoad::Reload && self.fns.loaded;
        drop(inventory_step);
        let stack_step = horizon_client::spans::startup::step("dp.pack_stack");
        let mut stack = pack_stack_with(
            &self.world_root,
            &resources,
            data,
            changes,
            saved.as_ref(),
            reload.then_some(self.cmds.vanilla_disabled),
            enabled_features,
            &additional,
        );
        stack.prepared = std::sync::Mutex::new(prepared);
        if mode == PackLoad::Reload && self.cmds.vanilla_disabled {
            // The saved selection has no `vanilla` to take the place from, so
            // it would read as 0 and flip the packs below it (and the passive
            // content above them) over the built-in pack's old place. A reload
            // keeps the place the live selection has, restored by pack identity
            // (as in `set_selected_packs`): a pack below the place that vanished
            // from disk must not move the place onto the pack above it.
            let at = self.fns.below_vanilla.min(self.fns.enabled.len());
            stack.below_vanilla = self.fns.enabled[..at]
                .iter()
                .filter(|id| stack.enabled.contains(id))
                .count();
        }
        // `ReloadableServerRegistries.reload`: the candidate's registry references bind and
        // validate before anything is published, so a refusal keeps the live library, tables
        // and timer queue.
        drop(stack_step);
        let prepared = horizon_client::spans::startup::time("dp.conditions", || {
            self.begin_condition_reload(&stack, &resources)
        })?;
        let context_step = horizon_client::spans::startup::step("dp.loop_context");
        let context = self
            .prepare_loop_context(&resources)
            .map_err(|error| ReloadStageError::DataSource(error.to_string()))?;
        drop(context_step);
        let prepared = self.apply_server_reload_callbacks(prepared);
        let world = if mode == PackLoad::Reload && self.remote.is_none() {
            Some(
                self.prepare_world_reload(&stack, &resources)
                    .map_err(|error| ReloadStageError::DataSource(error.to_string()))?,
            )
        } else {
            None
        };
        if let Some(root) = next_root {
            if self.is_logical_server() {
                let catalog = Creative::load(&resources).unwrap_or_else(|error| {
                    log::warn!("Horizon: creative catalog unavailable: {error}");
                    Creative::unavailable()
                });
                self.creative_screen
                    .replace_catalog(catalog, &self.pack.names);
            }
            self.options.resources = root.prepared().to_owned();
            self.pack.data_source = root.data().clone();
            self.pack.data_changes = root.data_changes().clone();
            self.mods.root_feature_flags = self.mods.candidate_feature_flags();
            self.mods.data_switched = true;
        }
        self.install_loop_context(context);
        if mode != PackLoad::Reload {
            self.fns = Default::default();
        }
        self.fns.packs = stack.packs.clone();
        self.fns.enabled = stack.enabled.clone();
        self.fns.below_vanilla = stack.below_vanilla;
        self.cmds.vanilla_disabled = stack.builtin.is_none();
        self.pack.additional_data = additional.into();
        // `WorldDataConfiguration(getSelectedPacks(...))` goes into the world data. A world
        // open's level is not in place yet: `finish_open_world` records it there.
        if mode != PackLoad::OpenWorld {
            self.record_pack_selection();
        }
        // Explicit reloads and fresh world opens both bind the content tables
        // before admission. A library-only load keeps the caller's world tables.
        if mode == PackLoad::OpenWorld {
            horizon_client::spans::startup::time("dp.world_tables", || {
                self.open_world_tables(&stack, &resources)
            })
            .map_err(|error| ReloadStageError::DataSource(error.to_string()))?;
            self.admit_pack_dialog_ids();
        }
        self.fns.loaded = true;
        self.fns.load_pending = true;
        if let Some(world) = world {
            self.install_world_tables(world);
            if self.is_logical_server() {
                self.creative_screen.invalidate_catalog();
                self.refresh_creative_catalog();
            }
        }
        horizon_client::spans::startup::time("dp.native_commands", || {
            self.build_native_commands(enabled_features)
        });
        horizon_client::spans::startup::time("dp.apply_reload", || {
            self.apply_server_reload(prepared, &stack)
        });
        horizon_client::spans::startup::time("dp.advancement_grants", || {
            self.run_native_advancement_grants()
        });
        // The schedule is the world's live `TimerQueue` `SavedData`, not pack
        // content: firing an event (`TimerQueue.tick`) and `/schedule clear`
        // (`TimerQueue.remove`) drop it from the queue, and a reload only
        // replaces the function library. Read the saved file when the world's
        // data loads, then keep the queue as it is.
        if !self.fns.schedule_loaded {
            self.fns.schedule_loaded = true;
            horizon_client::spans::startup::time("dp.schedule", || self.load_schedule());
        }
        Ok(stack)
    }
    /// `CommandFunction.parseCommand`: compile ordinary lines without running them.
    /// Macro lines are parsed
    /// only after substitution, but ordinary lines in a macro file still
    /// have to compile (`CommandFunction.fromLines`).
    pub(super) fn admit_store(&mut self, mut store: DataStore, stack: &PackStack) {
        // The predicate evaluator reads a `#tag` holder list as the bound tag's entries.
        if let Some(tags) = stack.tags.get() {
            tags.expand_predicates(&mut store.predicates);
        }
        // The candidate's named predicates/modifiers must also be available to
        // argument codecs before any of its functions can be exposed.
        self.sync_enchantment_registries();
        // `ReloadableServerRegistries.reload` binds the packs' tags before
        // `ServerFunctionLibrary` compiles its functions: an item or block
        // argument's `#tag` resolves against them.
        self.sync_pack_tag_ids();
        // `RegistryDataLoader` loaded the world's damage types before the
        // functions compile; on a world's first open they joined the catalog
        // only after the commands' registries were built.
        self.sync_damage_type_registry();
        // The same for the packs' worldgen ids and tags (`execute if biome ... #tag`).
        self.sync_worldgen_registries(stack);
        // /compute and /data resolve named providers at parse time, including
        // when compiling functions. Use the world's accepted definitions.
        for registry in [
            "minecraft:context_int_provider",
            "minecraft:context_float_provider",
        ] {
            if let Some(providers) = self.context_registry(registry) {
                let mut ids: Vec<_> = providers.keys().cloned().collect();
                ids.sort_unstable();
                self.ui
                    .registries
                    .by_registry
                    .entry(registry.into())
                    .or_default()
                    .ids = ids;
            }
        }
        // The functions compiled below name the game's advancements too, which a
        // world's first open has not listed yet.
        self.load_advancement_ids();
        // The same candidate the prepare step checked: on a world's first open its item tags
        // are not in the live tables yet.
        let (mut registries, errors) = self.check_slot_sources(&store);
        if !errors.is_empty() {
            log::error!("Horizon: slot sources changed after their check: {errors:?}");
            return;
        }
        // At a world's first open the packs' files are not installed yet.
        add_pack_tags(&mut registries, store.files.keys());
        registries.permission = self.fns.command_level();
        registries.functions = store.functions.keys().cloned().collect();
        registries.function_tags = store.function_tags.keys().cloned().collect();
        registries.predicates = store.predicates.keys().cloned().collect();
        registries.item_modifiers = store.item_modifiers.keys().cloned().collect();
        // A library-only load also needs the candidate's loot-table names.
        let pack_tables = store
            .files
            .keys()
            .filter_map(|id| id.strip_prefix("loot_table/"));
        registries
            .loot_tables
            .extend(pack_tables.map(str::to_owned));
        registries.loot_tables.sort();
        registries.loot_tables.dedup();
        // The candidate's recipes and advancements (`/recipe`, `/advancement`
        // parse against them while their functions compile, as `ResourceArgument`
        // resolves at parse in 26.4). `files` leaves out what only the built-in pack has,
        // the mods' own ones among it.
        let hidden = pack_filters(stack);
        for (field, kind) in [
            (&mut registries.recipes, "recipe/"),
            (&mut registries.advancements, "advancement/"),
        ] {
            field.extend(
                store
                    .files
                    .keys()
                    .filter_map(|id| id.strip_prefix(kind).map(str::to_owned)),
            );
            let selected = |id: &String| {
                let key = format!("{kind}{id}");
                let skipped = stack.skipped_recipes.get();
                let files = stack.skipped_files.get();
                !skipped.is_some_and(|skipped| skipped.contains(&key))
                    && !files.is_some_and(|files| files.contains(&key))
                    && !hidden
                        .iter()
                        .any(|filter| datapack::hides_content(filter, &key))
            };
            let content = stack.content.ids(kind.trim_end_matches('/'));
            field.extend(content.into_iter().filter(selected));
            field.sort();
            field.dedup();
        }
        for (id, ids) in [
            ("minecraft:predicate", &registries.predicates),
            ("minecraft:item_modifier", &registries.item_modifiers),
            ("minecraft:loot_table", &registries.loot_tables),
        ] {
            if let Some(entry) = registries.by_registry.get_mut(id) {
                entry.ids.clone_from(ids);
            }
        }
        let dispatcher = self.function_dispatcher();
        store.functions.retain(|id, function| {
            for line in &function.lines {
                if let datapack::FunctionLine::Command(line) = line
                    && let Err(error) = dispatcher.parse(line, &registries).executable()
                {
                    store.errors.push((
                        id.clone(),
                        format!(
                            "Invalid command {line:?}: {} at position {}",
                            error.message.plain(),
                            error.java_cursor()
                        ),
                    ));
                    return false;
                }
            }
            true
        });
        for (id, e) in &store.errors {
            log::warn!("Horizon: failed to load function {id}: {e}");
        }
        // The built-in source already includes passive content. Without
        // vanilla, only those content changes remain at vanilla's position
        // among the world packs (`PackRepository.openAllSelected`).
        let (below, above) = stack.enabled_split();
        let builtin = stack.builtin.as_ref().unwrap_or(&stack.content);
        let resources = below
            .into_iter()
            .chain(std::iter::once(builtin))
            .chain(above)
            .map(|pack| (pack.source().clone(), pack.filter()))
            .collect();
        if !self.regions.worker {
            let mut published = self
                .regions
                .global
                .template_sources
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *published = Arc::clone(&resources);
        }
        self.fns.resources = resources;
        self.fns.replace_store(store);
        self.sync_function_registries();
    }
    /// The item and block tags the world's packs define, as `TagLoader` binds
    /// them into the registries before the functions compile: the item and
    /// block arguments' `#tag` and the completions read them. Recomputed from
    /// the content tables, so a tag a pack no longer defines leaves again.
    pub(in crate::game) fn sync_pack_tag_ids(&mut self) {
        let item_tags = sorted_tag_ids(&self.items().item_tags);
        let block_tags = sorted_tag_ids(&self.items().block_tags);
        if self.world_adopted
            && self.remote.is_none()
            && let Some(tables) = self.save.tables.get()
        {
            tables.install_component_item_tags(&item_tags);
            tables.install_saved_item_registry(self.items().component_registry.clone());
        }
        let reg = &mut self.ui.registries;
        reg.item_tags.clone_from(&item_tags);
        reg.block_tags.clone_from(&block_tags);
        // `Registries::tags` reads an exported registry's entry first. Only
        // update one the export made: a new empty entry would also take over
        // `Registries::ids` and hide every item id.
        for (registry, tags) in [
            ("minecraft:item", item_tags),
            ("minecraft:block", block_tags),
        ] {
            if let Some(entry) = reg.by_registry.get_mut(registry) {
                entry.tags = tags;
            }
        }
        add_pack_tags(reg, self.fns.data_files().keys());
    }
    /// `MinecraftServer.getSelectedPacks(packRepository, true)`: the selected ids, lowest
    /// priority first, and every other available one, in id order.
    fn selected_pack_config(&self) -> datapack::Selection {
        let enabled = self.selected_packs();
        let mut disabled: Vec<String> = std::iter::once("vanilla".to_owned())
            .chain(self.fns.packs.iter().map(|p| p.id.clone()))
            .filter(|id| !enabled.contains(id))
            .collect();
        disabled.sort();
        disabled.dedup();
        (enabled, disabled)
    }
    /// `MinecraftServer.reloadResources` (and `WorldLoader` on a world open):
    /// `worldData.setDataConfiguration(new WorldDataConfiguration(getSelectedPacks(...)))`, so
    /// the next save writes the selection to level.dat's `DataPacks`. An older Horizon's
    /// `datapacks.json` follows it until that save removes the file.
    pub(super) fn record_pack_selection(&mut self) {
        if self.remote.is_some() || self.world_root.as_os_str().is_empty() {
            return;
        }
        let selection = self.selected_pack_config();
        let legacy = self.world_root.join(datapack::LEGACY_SELECTION_FILE);
        if legacy.is_file() {
            let json = serde_json::json!({"enabled": selection.0, "disabled": selection.1});
            let _ = std::fs::write(legacy, json.to_string());
        }
        self.level.data_packs = Some(selection);
    }
    /// A safe-mode load's saved selection: what loaded, with nothing disabled
    /// (`getSelectedPacks(repo, false)`; the legacy `datapacks.json` beside it
    /// holds the same until the next save writes level.dat and drops the file),
    /// so the next normal start finds the world's packs as new ones again.
    pub(super) fn record_safe_mode_selection(&mut self) {
        if self.remote.is_some() || self.world_root.as_os_str().is_empty() {
            return;
        }
        self.level.data_packs = Some((self.selected_packs(), Vec::new()));
    }
    /// Path of an older Horizon's `datapacks.json` when `level.dat` now carries the active pack
    /// selection and the legacy file should be dropped once that write succeeds.
    pub(super) fn legacy_pack_selection_to_drop(&self) -> Option<std::path::PathBuf> {
        (self.fns.loaded && self.remote.is_none() && self.level.data_packs.is_some())
            .then(|| self.world_root.join(datapack::LEGACY_SELECTION_FILE))
    }
    /// Once level.dat holds the selection the server runs with, an older Horizon's
    /// `datapacks.json` goes: it would stand for level.dat's `DataPacks` on the next open, and
    /// vanilla, which never reads it, could change the selection under it.
    pub(super) fn drop_legacy_pack_selection(&self) {
        if let Some(path) = self.legacy_pack_selection_to_drop() {
            let _ = std::fs::remove_file(path);
        }
    }
    /// `/recipe`'s ids: the built-in recipes under the resources root, the
    /// packs' (`recipe/<ns>:<path>` in the store, the built-in pack aside),
    /// and the loaded tables' (a native mod's, with no file). Recomputed
    /// from those sources, so a pack a reload drops leaves again.
    pub(in crate::game) fn sync_recipe_registries(&mut self) {
        let mut ids = crate::game::chat::resource_recipe_ids(&self.options.resources);
        ids.extend(
            self.fns
                .data_files()
                .keys()
                .filter_map(|id| id.strip_prefix("recipe/").map(str::to_owned)),
        );
        // The loaded tables' recipes, when they are loaded: a rebuild before
        // the world resources join has none, and `recipes()` would refuse.
        if self.world_tables.is_some() || self.res.rest.get().is_some() {
            ids.extend(
                self.recipes()
                    .by_type
                    .values()
                    .flat_map(|recipes| recipes.iter().map(|r| r.id.clone())),
            );
        }
        ids.sort();
        ids.dedup();
        self.ui.registries.recipes = ids;
    }
    /// `/advancement` parses against the tree's ids, and parsing comes before
    /// execution could load it: take the tree now, while the packs it reads are
    /// the ones this load staged. A library-only load stages no pack tables, so
    /// it must not freeze a pack-less tree in place of the prefetched one.
    fn load_advancement_ids(&mut self) {
        if self.world_tables.is_some() && self.remote.is_none() {
            self.advancement_tree();
        }
        self.sync_advancement_registries();
    }
    pub(super) fn sync_function_registries(&mut self) {
        self.sync_schedule_registry();
        self.sync_enchantment_registries();
        self.sync_recipe_registries();
        self.load_advancement_ids();
        let selected = self.selected_packs();
        let reg = &mut self.ui.registries;
        reg.functions = self.fns.store.functions.keys().cloned().collect();
        reg.function_tags = self.fns.store.function_tags.keys().cloned().collect();
        reg.predicates = self.fns.store.predicates.keys().cloned().collect();
        reg.item_modifiers = self.fns.store.item_modifiers.keys().cloned().collect();
        let sources = reg
            .by_registry
            .entry("minecraft:slot_source".into())
            .or_default();
        sources.ids = self.fns.store.slot_sources.keys().cloned().collect();
        sources.tags = self
            .fns
            .store
            .slot_source_tags
            .keys()
            .filter(|id| self.fns.store.slot_source_tag(id).is_ok())
            .cloned()
            .collect();

        reg.datapacks_enabled = selected;
        reg.datapacks_disabled = self
            .fns
            .packs
            .iter()
            .filter(|p| !self.fns.enabled.contains(&p.id))
            .map(|p| p.id.clone())
            .collect();
        if self.cmds.vanilla_disabled {
            reg.datapacks_disabled.insert(0, "vanilla".into());
        }
    }

    /// The worldgen ids and tags the world's packs add. `RegistryDataLoader` loads
    /// them before `ServerFunctionLibrary` compiles, so a function that names a
    /// pack's own `#tag` parses on the world's first open.
    fn sync_worldgen_registries(&mut self, stack: &PackStack) {
        let reg = &mut self.ui.registries;
        // A pack's worldgen ids join the completion registries
        // (`command-registries.json` lists only the game's own), and so do
        // its worldgen tag ids for the `#tag` completions. The packs are the
        // ones the world's worldgen is built from.
        let enabled: Vec<_> = stack.enabled_packs().collect();
        let (overrides, _) = horizon_client::datapack::worldgen_overrides(&enabled, |_| true);
        for (bundle, registry) in [
            ("biomes", "minecraft:worldgen/biome"),
            ("structures", "minecraft:worldgen/structure"),
            ("structure_sets", "minecraft:worldgen/structure_set"),
            ("template_pools", "minecraft:worldgen/template_pool"),
            ("processor_lists", "minecraft:worldgen/processor_list"),
        ] {
            let entry = reg.by_registry.entry(registry.to_owned()).or_default();
            for (id, _) in overrides.entries(bundle) {
                if !entry.ids.contains(&id.to_owned()) {
                    entry.ids.push(id.to_owned());
                }
            }
            entry.ids.sort();
        }
        let entry = reg
            .by_registry
            .entry("minecraft:worldgen/biome".to_owned())
            .or_default();
        for (id, _, _) in overrides.tags("biome_tags") {
            if !entry.tags.contains(&id.to_owned()) {
                entry.tags.push(id.to_owned());
            }
        }
        entry.tags.sort();
        let entry = reg
            .by_registry
            .entry("minecraft:worldgen/structure".to_owned())
            .or_default();
        for (id, _, _) in overrides.tags("structure_tags") {
            if !entry.tags.contains(&id.to_owned()) {
                entry.tags.push(id.to_owned());
            }
        }
        entry.tags.sort();
    }

    /// `RegistryDataLoader` loads the packs' dialogs before the functions that
    /// name them compile. The configuration sync later sets the ids in wire
    /// order (`sync_dialog_ids`), and `/reload` keeps that registry.
    fn admit_pack_dialog_ids(&mut self) {
        let packed: Vec<String> = self
            .pack_files()
            .kind("dialog")
            .map(|(id, _)| id.to_owned())
            .collect();
        let registry = self
            .ui
            .registries
            .by_registry
            .entry("minecraft:dialog".to_owned())
            .or_default();
        for id in packed {
            if !registry.ids.contains(&id) {
                registry.ids.push(id);
            }
        }
    }

    fn sync_schedule_registry(&mut self) {
        self.ui.registries.schedules = self.fns.schedule.event_ids().map(str::to_owned).collect();
    }

    // ---- scheduled events ------------------------------------------------------

    fn schedule_path(&self) -> std::path::PathBuf {
        self.world_root.join("data/minecraft/scheduled_events.dat")
    }
    fn load_schedule(&mut self) {
        let Some(root) = save::read_saved_dat(&self.schedule_path()) else {
            return;
        };
        let Some(Tag::List(events)) = root.get("data").and_then(|d| d.get("events")) else {
            return;
        };
        for e in events {
            let (Some(Tag::Long(time)), Some(Tag::String(id)), Some(_)) =
                (e.get("trigger_time"), e.get("id"), e.get("callback"))
            else {
                continue;
            };
            self.fns.schedule.schedule(&id.to_string_lossy(), *time);
        }
    }
    pub(super) fn save_schedule(&self) {
        if !self.fns.loaded || self.remote.is_some() {
            return;
        }
        let path = self.schedule_path();
        if let Err(error) = self.fns.schedule.save(&path) {
            log::warn!("{}: cannot save scheduled events: {error}", path.display());
        }
    }
}

/// The packs' tags of the registries the export names, beyond items and blocks:
/// they join its vanilla ones, and a `#tag` argument parses against both.
fn add_pack_tags<'a>(
    reg: &mut horizon_client_core::registries::Registries,
    files: impl Iterator<Item = &'a String>,
) {
    let files: Vec<&str> = files.filter_map(|id| id.strip_prefix("tags/")).collect();
    for registry in ["mob_effect", "enchantment", "damage_type"] {
        let tags = files
            .iter()
            .filter_map(|id| {
                let (ns, path) = id.split_once(':')?;
                let path = path.strip_prefix(registry)?.strip_prefix('/')?;
                Some(format!("{ns}:{path}"))
            })
            .collect();
        reg.set_pack_tags(&format!("minecraft:{registry}"), tags);
    }
}
