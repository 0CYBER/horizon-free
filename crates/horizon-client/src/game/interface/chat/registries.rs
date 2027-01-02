// Command registries, resource-id caches, block property maps, and suggestion lookup.

/// The ids `build_registries` lists from the prepared resources' folders.
/// The folders don't change while the game runs, so each root is read once
/// instead of at every world opening (thousands of files).
struct ResourceIds {
    recipes: Vec<String>,
    templates: Vec<String>,
    /// `entity-types.json`'s keys, sorted (empty when the file is missing).
    entity_types: Vec<String>,
    enchantments: Vec<String>,
    structures: Vec<String>,
    biomes: Vec<String>,
    clocks: Vec<String>,
    /// The overworld clock's timelines, their periods and time markers.
    timelines: Vec<(String, Option<i64>)>,
    markers: Vec<(String, TimeMarker)>,
}
static RESOURCE_IDS: Mutex<Vec<(PathBuf, Arc<ResourceIds>)>> = Mutex::new(Vec::new());

/// The `minecraft:` ids of the `.json` files directly in `dir`, sorted.
fn json_ids_in(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_suffix(".json")
                .map(|n| format!("minecraft:{n}"))
        })
        .collect();
    out.sort();
    out
}

/// The overworld clock's timelines (with their periods) and their time
/// markers, read from `data/minecraft/timeline`.
fn overworld_timelines(root: &Path) -> (Vec<(String, Option<i64>)>, Vec<(String, TimeMarker)>) {
    let dir = root.join("data/minecraft/timeline");
    let (mut timelines, mut markers) = (Vec::new(), Vec::new());
    for name in json_ids_in(&dir) {
        let path = dir.join(format!("{}.json", name.trim_start_matches("minecraft:")));
        let Ok(v) =
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap_or_default())
        else {
            continue;
        };
        if v["clock"].as_str() != Some("minecraft:overworld") {
            continue;
        }
        let period = v["period_ticks"].as_i64();
        timelines.push((name.clone(), period));
        for (marker, def) in v["time_markers"].as_object().into_iter().flatten() {
            let (ticks, show) = match def {
                serde_json::Value::Number(n) => (n.as_i64().unwrap_or(0), false),
                other => (
                    other["ticks"].as_i64().unwrap_or(0),
                    other["show_in_commands"].as_bool().unwrap_or(false),
                ),
            };
            markers.push((
                marker.clone(),
                TimeMarker {
                    ticks,
                    period,
                    show,
                },
            ));
        }
    }
    (timelines, markers)
}

/// The built-in recipes under a resources root (vanilla's and the content
/// mods'), for the pack sync in `functions.rs`: what `build_registries`
/// lists, without the packs' own recipes, which the store adds.
pub(in crate::game) fn resource_recipe_ids(root: &Path) -> Vec<String> {
    resource_ids(root).recipes.clone()
}
fn resource_ids(root: &Path) -> Arc<ResourceIds> {
    let mut cache = RESOURCE_IDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, ids)) = cache.iter().find(|(cached, _)| cached == root) {
        return ids.clone();
    }
    let data = root.join("data/minecraft");
    let entity_types = super::entity_type_rows::entity_type_rows(root).ids.clone();
    let (timelines, markers) = overworld_timelines(root);
    let ids = Arc::new(ResourceIds {
        // `/recipe <id>` must suggest a content mod's recipes too.
        recipes: json_ids_of_every_namespace(root, "recipe"),
        templates: templates_under(&root.join("worldgen/structure")),
        entity_types,
        // A content mod's enchantments too (`/enchant`, `/give` components).
        enchantments: json_ids_of_every_namespace(root, "enchantment"),
        structures: json_ids_in(&data.join("worldgen/structure")),
        biomes: json_ids_in(&data.join("worldgen/biome")),
        clocks: json_ids_in(&data.join("world_clock")),
        timelines,
        markers,
    });
    cache.push((root.to_owned(), ids.clone()));
    ids
}

/// Every block's properties and their values, as `/setblock` completes them.
pub(super) type BlockProperties = BTreeMap<String, Vec<(String, Vec<String>)>>;
static BLOCK_PROPERTIES: Mutex<Vec<(std::sync::Weak<dyn Send + Sync>, Arc<BlockProperties>)>> =
    Mutex::new(Vec::new());

/// `BlockProperties` of a block registry, listed once: a registry never
/// changes once built, and walking its tens of thousands of states took
/// about 30 ms of every world opening.
pub(super) fn block_properties(registry: &BlockRegistry) -> Arc<BlockProperties> {
    let key = registry.state_table_identity();
    let mut cache = BLOCK_PROPERTIES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, properties)) = cache.iter().find(|(cached, _)| cached.ptr_eq(&key)) {
        return properties.clone();
    }
    cache.retain(|(table, _)| table.strong_count() != 0);
    let mut blocks: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for id in 0..registry.len() {
        let Some(state) = registry.state(BlockStateId(id as u32)) else {
            continue;
        };
        let props = blocks.entry(state.name.clone()).or_default();
        for (k, v) in &state.properties {
            let values = props.entry(k.clone()).or_default();
            if !values.contains(v) {
                values.push(v.clone());
            }
        }
    }
    let properties: Arc<BlockProperties> = Arc::new(
        blocks
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().collect()))
            .collect(),
    );
    cache.push((key, properties.clone()));
    properties
}

static COMMAND_EXPORTS: Mutex<Vec<(PathBuf, Option<Arc<Registries>>)>> = Mutex::new(Vec::new());

/// What the registries take from a folder's `command-registries.json`
/// (vanilla's built-in registries), read once like the resource ids: parsing
/// its 1.6 MB again took about 15 ms of every world opening. Only the part
/// the registries fill from stays, not the parsed export (4.2 MB, against
/// 2.2 MB). A dedicated server opens its world once and keeps nothing.
pub(super) fn command_export(dir: &Path, keep: bool) -> Option<Arc<Registries>> {
    let mut cache = COMMAND_EXPORTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, export)) = cache.iter().find(|(cached, _)| cached == dir) {
        return export.clone();
    }
    let export = std::fs::read(dir.join("command-registries.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .map(|export| Arc::new(Registries::from_export(&export)));
    if keep {
        cache.push((dir.to_owned(), export.clone()));
    }
    export
}

/// The ids of the `.json` files in `data/<namespace>/<kind>` of every
/// namespace of `root` (vanilla's and the content mods'), sorted.
fn json_ids_of_every_namespace(root: &Path, kind: &str) -> Vec<String> {
    let data = root.join("data");
    let mut namespaces: std::collections::BTreeSet<String> = std::fs::read_dir(&data)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    // A prepared root's namespaces live in its data file, not on the disk.
    if let Some(files) = horizon_core::prepared_files::files_under(&data) {
        namespaces.extend(
            files
                .iter()
                .filter_map(|f| Some(f.split_once('/')?.0.to_owned())),
        );
    }
    let mut out: Vec<String> = namespaces
        .iter()
        .flat_map(|ns| ids_in(&data.join(ns).join(kind), "json", ns))
        .collect();
    out.sort();
    out
}

/// The templates of every namespace folder under `root` (vanilla's and the
/// content mods'), as `namespace:path`, sorted.
fn templates_under(root: &Path) -> Vec<String> {
    let Ok(namespaces) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<String> = namespaces
        .flatten()
        .filter(|e| e.path().is_dir())
        .flat_map(|e| ids_in(&e.path(), "nbt", &e.file_name().to_string_lossy()))
        .collect();
    out.sort();
    out
}

/// The `namespace:` ids of the `extension` files under `root`, sorted.
fn ids_in(root: &Path, extension: &str, namespace: &str) -> Vec<String> {
    let suffix = format!(".{extension}");
    // A prepared root's folder: from its data file, without listing the disk.
    if let Some(files) = horizon_core::prepared_files::files_under(root) {
        let mut out: Vec<String> = files
            .iter()
            .filter_map(|file| file.strip_suffix(&suffix))
            .filter(|path| !path.is_empty() && !path.ends_with('/'))
            .map(|path| format!("{namespace}:{path}"))
            .collect();
        out.sort();
        return out;
    }
    let mut out = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            // The listing's own type, without another look at each file; a
            // link is followed, as `Path::is_dir` does.
            let is_dir = e
                .file_type()
                .is_ok_and(|t| t.is_dir() || (t.is_symlink() && path.is_dir()));
            if is_dir {
                stack.push(path);
            } else if path.extension().and_then(|x| x.to_str()) == Some(extension)
                && let Ok(rel) = path.strip_prefix(root)
            {
                out.push(format!(
                    "{namespace}:{}",
                    rel.with_extension("").to_string_lossy().replace('\\', "/")
                ));
            }
        }
    }
    out.sort();
    out
}

/// `SuggestionProviders.SUMMONABLE_ENTITIES`: Entity types available for
/// `/summon` autocomplete, filtering out types that cannot be summoned.
pub(super) fn summonable_entities(
    entity_types: &[String],
    mob_types: impl IntoIterator<Item = impl AsRef<str>>,
) -> Vec<String> {
    let mut summonable: Vec<String> = if !entity_types.is_empty() {
        entity_types
            .iter()
            .filter(|id| !matches!(id.as_str(), "minecraft:player" | "minecraft:fishing_bobber"))
            .cloned()
            .collect()
    } else {
        let mut list: Vec<String> = mob_types
            .into_iter()
            .map(|k| horizon_client::command::args::normalize(k.as_ref()))
            .filter(|id| !matches!(id.as_str(), "minecraft:player" | "minecraft:fishing_bobber"))
            .collect();
        list.extend(
            [
                "minecraft:item",
                "minecraft:experience_orb",
                "minecraft:falling_block",
                "minecraft:arrow",
                "minecraft:lightning_bolt",
                "minecraft:minecart",
                "minecraft:chest_minecart",
                "minecraft:hopper_minecart",
                "minecraft:furnace_minecart",
                "minecraft:tnt_minecart",
                "minecraft:wind_charge",
                "minecraft:breeze_wind_charge",
            ]
            .map(String::from),
        );
        list
    };
    // content mods' thrown types.
    let thrown = horizon_client::projectiles::thrown_types().iter();
    summonable.extend(thrown.map(|t| t.id.to_owned()));
    summonable.sort();
    summonable.dedup();
    summonable
}

impl Game<'_> {
    /// The caches `build_registries` and `join_server` read (`resource_ids`,
    /// `block_properties`, `command_export`, `builtin_registries`), filled on a helper
    /// thread while the title screen is up: the first world opened or server joined
    /// built them in its frame (20 ms of the Join click on an M4 Pro). Whoever needs one
    /// before it is done waits for it, as before.
    pub(super) fn preload_registries(&self) {
        if self.options.dedicated.is_some() {
            return;
        }
        let dirs = [self.options.resources.clone(), self.ui.vanilla_root.clone()];
        let registry = self.pack.assets.registry.clone();
        let spawned = std::thread::Builder::new()
            .name("Registries preload".into())
            .spawn(move || {
                horizon_threads::behind_server();
                super::remote::builtin_registries(&dirs[0]);
                resource_ids(&dirs[0]);
                block_properties(&registry);
                for dir in &dirs {
                    if command_export(dir, true).is_some() {
                        break;
                    }
                }
            });
        if let Err(e) = spawned {
            log::warn!("Horizon: registries preload: {e}");
        }
    }
    /// `PlayerList.isOp` for the single-player owner: the world's Allow Commands.
    pub(super) fn allow_commands(&self) -> bool {
        self.level.allow_commands == Some(true)
    }
    /// `IntegratedServer.setWorldAllowCommands`, then `updatePermissions`.
    pub(super) fn set_allow_commands(&mut self, allow: bool) {
        self.level.allow_commands = Some(allow);
        self.ui.registries.permission = owner_permission(allow);
    }
    /// Commands the game issues itself (the server console, harnesses, the
    /// control socket) run at the owner's level whatever Allow Commands says.
    pub(super) fn as_console<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let level = std::mem::replace(&mut self.ui.registries.permission, 4);
        let out = f(self);
        self.ui.registries.permission = level;
        out
    }
    /// `ResourceOrIdArgument`'s loot tables are the server's: every table the
    /// world plays with, the game's, the content mods' and its packs'.
    pub(in crate::game) fn sync_loot_table_ids(&mut self) {
        let mut ids: Vec<String> = self.items().loot_table_ids().map(str::to_owned).collect();
        ids.sort();
        // The tags an inline `#tag` may name, from the loaded loot data
        // beside the tables. The entry carries the ids too: `ids()` reads
        // an entry's ids ahead of the `loot_tables` list.
        let tags = self.server_loot.get().map_or_else(Vec::new, |loot| {
            horizon_world::loot::LootTags::tag_names(loot.as_ref(), "loot_table")
                .unwrap_or_default()
        });
        let entry = self
            .ui
            .registries
            .by_registry
            .entry("minecraft:loot_table".into())
            .or_default();
        entry.ids.clone_from(&ids);
        entry.tags = tags;
        self.ui.registries.loot_tables = ids;
    }
    /// `ResourceArgument`'s damage types are the server's: the installed
    /// catalog's, vanilla's with the content mods' and the world packs'. A world
    /// opening installs its catalog after [`Self::build_registries`] ran, so
    /// function admission syncs again before it compiles the pack's functions.
    pub(in crate::game) fn sync_damage_type_registry(&mut self) {
        self.ui.registries.damage_types = self
            .health_resources
            .damage
            .entries()
            .map(|(_, d)| d.name.clone())
            .collect();
        self.ui.registries.sync_damage_type_ids();
    }
    /// Registry contents for argument parsing (built when a world opens).
    pub(super) fn build_registries(&mut self) {
        let permission = owner_permission(self.allow_commands());
        let reg = &mut self.ui.registries;
        reg.permission = permission;
        let ids = resource_ids(&self.options.resources);
        // Not the built-in list alone: a rebuild after the packs loaded (the
        // world open's second build, in `load_world_state`) must keep their
        // recipes, so recompute them as the pack sync does.
        self.sync_recipe_registries();
        // The tree in place (a rebuild after it loaded keeps its ids for
        // `/advancement`); the pack sync replaces them on a pack load.
        self.sync_advancement_registries();
        self.sync_loot_table_ids();
        // ResourceOrIdArgument decodes an inline feature while the command is
        // parsed, with the codec and blocks placement uses (the world's live features,
        // installed while it was prepared, before its registries are built).
        self.ui.registries.inline_feature = self.res.behaviours().live_features().map(|features| {
            horizon_client_core::registries::InlineFeatureCheck::new(move |tag| {
                let json = horizon_client::scoreboard::tag_to_json(tag).to_string();
                features
                    .decode_inline(&json)
                    .map(drop)
                    .map_err(|e| e.to_string())
            })
        });
        self.ui.registries.templates = ids.templates.clone();
        self.ui.registries.sounds = self.audio.event_names();
        self.ui.registries.attributes = [
            "armor",
            "armor_toughness",
            "attack_damage",
            "attack_knockback",
            "attack_speed",
            "block_break_speed",
            "block_interaction_range",
            "burning_time",
            "camera_distance",
            "explosion_knockback_resistance",
            "entity_interaction_range",
            "fall_damage_multiplier",
            "flying_speed",
            "follow_range",
            "gravity",
            "jump_strength",
            "knockback_resistance",
            "luck",
            "max_absorption",
            "max_health",
            "mining_efficiency",
            "movement_efficiency",
            "movement_speed",
            "oxygen_bonus",
            "safe_fall_distance",
            "scale",
            "sneaking_speed",
            "spawn_reinforcements",
            "step_height",
            "submerged_mining_speed",
            "sweeping_damage_ratio",
            "tempt_range",
            "water_movement_efficiency",
        ]
        .iter()
        .map(|a| format!("minecraft:{a}"))
        .collect();
        let reg = &mut self.ui.registries;
        let mut items: Vec<String> = self
            .res
            .items()
            .order
            .iter()
            .map(|s| s.to_string())
            .collect();
        items.sort();
        reg.items = items;
        reg.item_tags = self
            .res
            .items()
            .item_tags
            .keys()
            .map(|k| horizon_client::command::args::normalize(k))
            .collect();
        reg.item_tags.sort();
        reg.block_tags = self
            .res
            .items()
            .block_tags
            .keys()
            .map(|k| horizon_client::command::args::normalize(k))
            .collect();
        reg.block_tags.sort();
        reg.blocks = block_properties(&self.pack.assets.registry).into();
        reg.summonable = summonable_entities(&ids.entity_types, self.res.mob_types().keys());
        let mut types = ids.entity_types.clone();
        if types.is_empty() {
            types = reg.summonable.clone();
            types.push("minecraft:player".into());
            types.sort();
        }
        reg.entity_types = types;
        // The mob effect registry: every effect `/effect` and the
        // `mob_effect` resource arguments accept.
        reg.effects = horizon_client::brewing::all_effects()
            .map(|e| horizon_client::brewing::namespaced(e.id).to_owned())
            .collect();
        reg.effects.sort();
        reg.enchantments = ids.enchantments.clone();
        reg.structures = ids.structures.clone();
        reg.biomes = ids.biomes.clone();
        reg.clocks = ids.clocks.clone();
        reg.dimensions = vec![
            "minecraft:overworld".into(),
            "minecraft:the_nether".into(),
            "minecraft:the_end".into(),
        ];
        reg.players = vec![PLAYER_NAME.into()];
        // Timelines of the overworld clock and their time markers.
        self.ui.timelines = ids.timelines.iter().cloned().collect();
        self.ui.markers = ids.markers.iter().cloned().collect();
        // Vanilla's built-in registries (mob effects, components, dialogs...).
        for dir in [&self.options.resources, &self.ui.vanilla_root] {
            if let Some(export) = command_export(dir, self.options.dedicated.is_none()) {
                self.ui.registries.fill_from_exported(&export);
                break;
            }
        }
        // The features the open world can place, its data packs' and mods' among them. Like
        // vanilla's worldgen registries they change with the world, not with `/reload`.
        if self.remote.is_none()
            && let Some(features) = self.res.behaviours().live_features()
        {
            let registries = &mut self.ui.registries.by_registry;
            for registry in [
                "minecraft:worldgen/feature",
                "minecraft:worldgen/placed_feature",
            ] {
                if let Some(ids) = features.registry_ids(registry) {
                    registries.entry(registry.to_owned()).or_default().ids =
                        ids.iter().cloned().collect();
                }
            }
        }
        // After the export: its damage type entry brings vanilla's tags, which the ids join.
        self.sync_damage_type_registry();
        let reg = &mut self.ui.registries;
        // EntitySelectorParser uses the keyed registry in preference to
        // the flat list. Keep the export's tags and vanilla ids in both views.
        let catalog = super::general::general_type_catalog();
        if catalog.len() != 0 {
            let keyed = reg
                .by_registry
                .entry("minecraft:entity_type".into())
                .or_default();
            reg.entity_types.extend(keyed.ids.iter().cloned());
            reg.entity_types
                .extend((0..catalog.len()).map(|slot| catalog.key(slot).to_owned()));
            reg.entity_types.sort_unstable();
            reg.entity_types.dedup();
            keyed.ids.clone_from(&reg.entity_types);
        }
        // Mod-declared attributes (`Registrar::declare_attribute`) join both the
        // flat list and the exported `minecraft:attribute` registry so `/attribute`
        // accepts and completes them.
        let mut mod_attributes: Vec<String> = self
            .motion
            .attributes
            .attributes()
            .map(|(_, attr)| attr.name.clone())
            .filter(|id| !id.starts_with("minecraft:"))
            .collect();
        if !mod_attributes.is_empty() {
            mod_attributes.sort_unstable();
            mod_attributes.dedup();
            let keyed = reg
                .by_registry
                .entry("minecraft:attribute".into())
                .or_default();
            reg.attributes.extend(keyed.ids.iter().cloned());
            reg.attributes.extend(mod_attributes);
            reg.attributes.sort_unstable();
            reg.attributes.dedup();
            keyed.ids.clone_from(&reg.attributes);
        }
        // Native component names were validated and frozen before resources loaded.
        // The same inventory supplies both wire IDs and command components.
        for (_, name) in horizon_protocol::item::custom::entries() {
            if !reg.persistent_components.iter().any(|entry| entry == name) {
                reg.persistent_components.push(name.to_owned());
            }
        }
        reg.timelines = self.ui.timelines.keys().cloned().collect();
        reg.time_markers = self
            .ui
            .markers
            .iter()
            .filter(|(_, m)| m.show)
            .map(|(k, _)| k.clone())
            .collect();
        if let Some(tables) = &self.world_tables {
            let bound = &tables.bound;
            for &kind in horizon_client::lan::data::world::KINDS {
                let ids = bound
                    .files
                    .entries(kind)
                    .map(|(id, _)| id.to_owned())
                    .collect();
                reg.by_registry
                    .entry(format!("minecraft:{kind}"))
                    .or_default()
                    .ids = ids;
            }
            reg.clocks
                .clone_from(&reg.by_registry["minecraft:world_clock"].ids);
            reg.timelines
                .clone_from(&reg.by_registry["minecraft:timeline"].ids);
            reg.time_markers = bound
                .markers
                .values()
                .flatten()
                .filter(|(_, marker)| marker.show)
                .map(|(id, _)| id.clone())
                .collect();
            reg.time_markers.sort();
            reg.time_markers.dedup();
            self.ui.markers = bound
                .markers
                .get(OVERWORLD_CLOCK)
                .into_iter()
                .flatten()
                .map(|(name, marker)| (name.clone(), *marker))
                .collect();
        }
        self.sync_enchantment_registries();
        if self.remote.is_none() {
            self.ui.registries.selector_tokens = super::native_entity_selectors::selector_tokens();
        }
        // After the export, which keys the registry with vanilla's tags.
        self.sync_stat_registries();
        self.sync_pack_tag_ids();
    }
    /// The block the player is looking at, for coordinate suggestions, and
    /// the entity, for entity arguments (ClientSuggestionProvider).
    /// `ClientSuggestionProvider.getRelevantCoordinates` and
    /// `getAbsoluteCoordinates` read `Minecraft.hitResult` only when it is a
    /// block: an entity in front of the block leaves the `~` defaults.
    fn refresh_dynamic_registries(&mut self) {
        let hit = if self.pick_entity_hit().is_some() {
            None
        } else {
            self.pick()
        };
        self.ui.registries.target_block = hit.as_ref().map(|h| h.pos);
        self.ui.registries.target_point =
            hit.map(|h| h.point.map(horizon_core::java_number::format_fixed2));
        self.ui.registries.selected_entities = self.crosshair_entity_uuid().into_iter().collect();
        // ClientPacketListener.getOnlinePlayerNames on a server.
        if let Some(names) = self.remote_online_names() {
            self.ui.registries.players = names;
        }
        // ClientPacketListener.levels(): the level keys of the login packet,
        // data-pack and mod dimensions included.
        if let Some(levels) = self
            .remote
            .as_ref()
            .map(|r| r.levels.clone())
            .filter(|l| !l.is_empty())
        {
            self.ui.registries.dimensions = levels;
        }
        self.ui.registries.custom_completions = self.remote_custom_completions();
        // The sender a mod's own argument completion answers for: this player, whose permission
        // level is `registries.permission`. A server completion sets it from the guest asking
        // (`guest_suggestions`); the console has none.
        self.ui.registries.sender = self
            .remote
            .as_ref()
            .filter(|remote| remote.logged_in && remote.profile != 0)
            .map(|remote| horizon_client_core::registries::CommandSender {
                uuid: remote.profile,
                name: remote.profile_name.clone(),
            });
        // A guest's `/recipe` parses against the server's recipes, which
        // arrive as syncs, not pack loads: refresh them from the synced
        // tables (`recipes()` reads those on a guest).
        if self.remote.is_some() {
            self.sync_recipe_registries();
        }
    }
    /// ServerCommandSuggestionsProvider: the completions of a guest's command.
    /// `TagCommand`'s `tag remove` completes from `getTags`, the tags of the
    /// parsed `targets`, which only the server can resolve and does as the
    /// guest (`EntityArgument.getEntities(c, "targets")`).
    pub(super) fn guest_command_suggestions(
        &mut self,
        conn: u32,
        d: &Dispatcher,
        command: &str,
    ) -> ((usize, usize), Vec<Suggestion>) {
        let parse = d.parse(command, &self.ui.registries);
        let ((start, end), mut suggestions) =
            d.client_suggestions(&parse, command.len(), &self.ui.registries);
        let mut range = (start, end);
        if matches!(
            d.suggests_at(&parse, command.len(), self.ui.registries.permission),
            Some(Suggests::EntityTags)
        ) {
            let (_, at, context) = parse.context.suggestion_context(command.len());
            let at = at.min(command.len());
            let tags = self
                .as_guest(conn, |g| g.tag_suggestion_values(context))
                .unwrap_or_default();
            let tags = tag_suggestions(command, at, &tags);
            if !tags.is_empty() {
                suggestions.extend(tags);
                // `Suggestions.merge`: the word the tags complete, not the
                // empty range an answer-less local list leaves.
                range = (at, command.len());
            }
        }
        (range, suggestions)
    }
    /// `TagCommand.getTags`: every tag of the parsed `targets`, each once.
    pub(in crate::game) fn tag_suggestion_values(&mut self, ctx: &Context) -> Vec<String> {
        let Ok(targets) = self.entities(ctx, "targets", false) else {
            return Vec::new();
        };
        let mut tags: Vec<String> = Vec::new();
        for target in targets {
            for tag in self
                .beside(target, |g| g.tags_of(target))
                .unwrap_or_default()
            {
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
            }
        }
        tags
    }
}

/// `IntegratedServer.getProfilePermissions` for the owner: `OWNER` (4) when
/// commands are allowed, else `ALL` (0).
fn owner_permission(allow_commands: bool) -> u8 {
    if allow_commands { 4 } else { 0 }
}
