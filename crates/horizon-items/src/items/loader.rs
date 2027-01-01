use super::*;

/// `order`'s items in the registry's order (`command-registries.json`'s
/// `items`, exported from the game); `order` itself when that is missing.
fn registry_order(root: &Path, order: &[Arc<str>]) -> Vec<Arc<str>> {
    let listed: Vec<String> = fs::read(root.join("command-registries.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| serde_json::from_value(v["items"].clone()).ok())
        .unwrap_or_default();
    if listed.is_empty() {
        return order.to_vec();
    }
    let known: HashSet<&str> = order.iter().map(|i| &**i).collect();
    listed
        .iter()
        .filter(|i| known.contains(i.as_str()))
        .map(|i| Arc::from(i.as_str()))
        .collect()
}

pub(super) fn load_instruments(root: &Path, overlay: &PackOverlay) -> HashMap<String, Instrument> {
    data_files(root, "instrument", overlay)
        .into_iter()
        .map(|(id, v)| (id, parse_instrument(&v)))
        .collect()
}
pub(super) fn load_songs(root: &Path, overlay: &PackOverlay) -> HashMap<String, Song> {
    data_files(root, "jukebox_song", overlay)
        .into_iter()
        .map(|(id, v)| {
            let sound = match &v["sound_event"] {
                Value::String(s) => s.clone(),
                other => other["sound_id"].as_str().unwrap_or("").to_owned(),
            };
            (
                id,
                Song {
                    sound,
                    length_ticks: (v["length_in_seconds"].as_f64().unwrap_or(0.0) as f32 * 20.0)
                        .ceil() as i64,
                    comparator: v["comparator_output"].as_i64().unwrap_or(0) as i32,
                    description: v["description"].clone(),
                },
            )
        })
        .collect()
}

/// An entity type id or `#tag` as the set of entity type ids it names.
fn entity_spec(tags: &HashMap<String, HashSet<String>>, spec: &str) -> HashSet<String> {
    match spec.strip_prefix('#') {
        Some(tag) => tags.get(tag).cloned().unwrap_or_default(),
        None => HashSet::from([spec.to_owned()]),
    }
}

/// `minecraft:mob_visibility` (`targeting_entity_types` is one id, a `#tag`,
/// or a list) when the object is present and names at least one type.
pub(super) fn parse_mob_visibility(
    v: &Value,
    tags: &HashMap<String, HashSet<String>>,
) -> Option<MobVisibility> {
    if !v.is_object() {
        return None;
    }
    let visibility = v.get("visibility")?.as_f64()? as f32;
    let targeting = match v.get("targeting_entity_types")? {
        Value::String(spec) => entity_spec(tags, spec),
        Value::Array(list) => list
            .iter()
            .filter_map(Value::as_str)
            .flat_map(|spec| entity_spec(tags, spec))
            .collect(),
        _ => return None,
    };
    if targeting.is_empty() {
        return None;
    }
    Some(MobVisibility {
        targeting,
        visibility,
    })
}

impl Items {
    /// Load item data; bind the world's damage catalog before preparing recipes.
    pub fn load(
        root: &Path,
        registry: &BlockRegistry,
        facts: &BlockFacts,
        overlay: &PackOverlay,
        defaults: &ItemDefaults,
    ) -> Result<Self> {
        Self::load_with_enchantments(root, registry, facts, overlay, defaults, None)
    }

    /// `MinecraftServer.reloadResources` rebinds tags on the world's existing
    /// enchantments. The component and recipe codecs must see the same entries.
    pub fn load_with_enchantments(
        root: &Path,
        registry: &BlockRegistry,
        facts: &BlockFacts,
        overlay: &PackOverlay,
        defaults: &ItemDefaults,
        kept: Option<&crate::enchant::Enchantments>,
    ) -> Result<Self> {
        let mut block_for_item: HashMap<&str, BlockStateId> = HashMap::new();
        let mut block_items = HashMap::new();
        // A block's states are contiguous. Keep the last state's item for the
        // reverse map, but only the default state's item for placement.
        let mut default = None;
        let mut states = facts.states.iter().enumerate().peekable();
        let mut previous = None;
        while let Some((i, state)) = states.next() {
            if previous != Some(&state.name) {
                default = registry.default_state(&state.name);
                previous = Some(&state.name);
            }
            if default == Some(BlockStateId(i as u32)) && &*state.item != "minecraft:air" {
                block_for_item
                    .entry(&state.item)
                    .or_insert(BlockStateId(i as u32));
            }
            if states
                .peek()
                .is_none_or(|(_, next)| next.name != state.name)
            {
                block_items.insert(state.name.to_string(), state.item.to_string());
            }
        }
        // Block.asItem is not an inverse of BlockItem.getBlock: several items
        // may place the same block. Read their normal compiled bindings too.
        let (bindings, present) = crate::flowers::load_item_block_bindings(root)?;
        for (item, block) in &bindings {
            if let Some(state) = registry.default_state(block) {
                block_for_item.entry(item).or_insert(state);
            }
        }
        let mut items = Self::load_bound(
            root,
            &block_for_item,
            overlay,
            defaults,
            kept,
            present.then_some(&bindings),
        )?;
        items.block_items = Arc::new(block_items);
        let path = root.join(MOD_ITEM_BLOCKS);
        match fs::read(&path) {
            Ok(bytes) => {
                let mappings: HashMap<String, String> = serde_json::from_slice(&bytes)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                for (item, block) in mappings {
                    let state = registry
                        .default_state(&block)
                        .ok_or_else(|| format!("{item}: block {block:?} is not a block"))?;
                    let info = Arc::make_mut(&mut items.items)
                        .get_mut(item.as_str())
                        .ok_or_else(|| format!("{item}: not an item"))?;
                    info.block = Some(state);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display()).into()),
        }
        for info in Arc::make_mut(&mut items.items).values_mut() {
            if let Some(block) = info.block {
                info.places_shulker_box = facts.get(block).has_class("ShulkerBoxBlock");
            }
        }
        Ok(items)
    }
    /// Every item's defaults, tags and block-to-item identities, without
    /// placement state ids (for headless tools that never place blocks).
    pub fn catalog(root: &Path, overlay: &PackOverlay, defaults: &ItemDefaults) -> Result<Self> {
        let mut items = Self::load_with(root, &HashMap::new(), overlay, defaults, None)?;
        items.block_items = Arc::new(ingredient_defaults::block_items(root)?);
        ingredient_defaults::load_component_damage_registry(root, overlay, &mut items)?;
        Ok(items)
    }
    /// Build a standalone catalog against the owning world's already loaded
    /// damage registry. Reloading recipes must not decode new damage definitions.
    pub fn catalog_with_damage_registry(
        root: &Path,
        overlay: &PackOverlay,
        defaults: &ItemDefaults,
        damage: horizon_client_core::registries::RegistryIds,
    ) -> Result<Self> {
        let mut items = Self::load_with(root, &HashMap::new(), overlay, defaults, None)?;
        items.block_items = Arc::new(ingredient_defaults::block_items(root)?);
        Arc::make_mut(&mut items.component_registry)
            .by_registry
            .insert("minecraft:damage_type".into(), damage);
        Ok(items)
    }
    pub(super) fn load_with(
        root: &Path,
        block_for_item: &HashMap<&str, BlockStateId>,
        overlay: &PackOverlay,
        defaults: &ItemDefaults,
        kept: Option<&crate::enchant::Enchantments>,
    ) -> Result<Self> {
        Self::load_bound(root, block_for_item, overlay, defaults, kept, None)
    }

    fn load_bound(
        root: &Path,
        block_for_item: &HashMap<&str, BlockStateId>,
        overlay: &PackOverlay,
        defaults: &ItemDefaults,
        kept: Option<&crate::enchant::Enchantments>,
        bindings: Option<&HashMap<String, String>>,
    ) -> Result<Self> {
        let entity_tag_order = load_tag_lists(root, "entity_type", overlay)?;
        let entity_tags = tag_sets(&entity_tag_order);
        let block_entity_tag_order = load_tag_lists(root, "block_entity_type", overlay)?;
        let block_entity_tags = tag_sets(&block_entity_tag_order);
        let by_item = |name: &str| -> Result<HashMap<String, String>> {
            let path = root.join(name);
            match fs::read(&path) {
                Ok(bytes) => Ok(serde_json::from_slice(&bytes)
                    .map_err(|e| format!("{}: {e}", path.display()))?),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
                Err(e) => Err(format!("{}: {e}", path.display()).into()),
            }
        };
        let mod_remainders = by_item(MOD_CRAFT_REMAINDERS)?;
        let mod_templates = by_item(MOD_ITEM_TEMPLATES)?;
        let path = root.join(MOD_ITEM_ARM_POSES);
        let mod_arm_poses: HashMap<String, horizon_core::arm_pose::ArmPose> =
            match fs::read(&path) {
                Ok(bytes) => serde_json::from_slice(&bytes)
                    .map_err(|e| format!("{}: {e}", path.display()))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
                Err(e) => return Err(format!("{}: {e}", path.display()).into()),
            };
        let path = root.join(MOD_ITEM_TIMED_SHRINK);
        let timed_items: HashMap<String, std::num::NonZeroU16> = match fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => return Err(format!("{}: {e}", path.display()).into()),
        };
        let component_defaults = ingredient_defaults::component_defaults(defaults)?;
        let mut items = HashMap::new();
        let mut order = Vec::new();
        let mut mob_visibility = HashMap::new();
        for (name, c) in defaults.entries() {
            let id: Arc<str> = Arc::from(name.as_str());
            let tool = c["minecraft:tool"]["rules"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| ToolRule {
                    blocks: match &r["blocks"] {
                        Value::String(s) => vec![s.clone()],
                        Value::Array(a) => a
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect(),
                        _ => vec![],
                    },
                    speed: r["speed"].as_f64().map(|v| v as f32),
                    correct: r["correct_for_drops"].as_bool(),
                })
                .collect();
            let modifier = |kind: &str| -> f32 {
                c["minecraft:attribute_modifiers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|m| {
                        m["type"].as_str() == Some(kind)
                            && m["operation"].as_str() == Some("add_value")
                    })
                    .filter_map(|m| m["amount"].as_f64())
                    .sum::<f64>() as f32
            };
            let food = c.get("minecraft:food").map(|f| {
                (
                    f["nutrition"].as_u64().unwrap_or(0) as u32,
                    f["saturation"].as_f64().unwrap_or(0.0) as f32,
                )
            });
            let can_always_eat = c
                .get("minecraft:food")
                .and_then(|f| f.get("can_always_eat"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            items.insert(
                id.clone(),
                ItemInfo {
                    id: id.clone(),
                    max_stack: c["minecraft:max_stack_size"].as_u64().unwrap_or(64) as u32,
                    max_damage: c["minecraft:max_damage"].as_u64().unwrap_or(0) as u32,
                    damage: c["minecraft:damage"].as_i64().unwrap_or(0).max(0) as i32,
                    block: block_for_item.get(name.as_str()).copied(),
                    // A catalog places no block: vanilla's shulker boxes are
                    // known by id, and `load` asks every placed block instead.
                    places_shulker_box: name
                        .strip_prefix("minecraft:")
                        .is_some_and(|path| path.ends_with("shulker_box")),
                    tool,
                    tool_default_speed: c["minecraft:tool"]["default_mining_speed"]
                        .as_f64()
                        .unwrap_or(1.0) as f32,
                    tool_damage_per_block: c
                        .get("minecraft:tool")
                        .map(|t| t["damage_per_block"].as_u64().unwrap_or(1) as u32),
                    can_destroy_blocks_in_creative:
                        c["minecraft:tool"]["can_destroy_blocks_in_creative"]
                            .as_bool()
                            .unwrap_or(true),
                    food,
                    can_always_eat,
                    kinetic_timing: c
                        .get("minecraft:kinetic_weapon")
                        .and_then(crate::kinetic_weapon::UseTiming::from_json),
                    // Consumable.CODEC's defaults.
                    death_protection: c
                        .get("minecraft:death_protection")
                        .map(parse_death_effects)
                        .transpose()
                        .map_err(|e| format!("{name}: {e}"))?,
                    consumable: c
                        .get("minecraft:consumable")
                        .map(parse_consumable)
                        .transpose()
                        .map_err(|e| format!("{name}: {e}"))?,
                    use_remainder: c["minecraft:use_remainder"]["id"]
                        .as_str()
                        .map(str::to_owned),
                    use_cooldown: c
                        .get("minecraft:use_cooldown")
                        .and_then(crate::cooldowns::UseCooldown::from_json),
                    model: c["minecraft:item_model"]
                        .as_str()
                        .unwrap_or(name)
                        .to_owned(),
                    tooltip_style: c["minecraft:tooltip_style"].as_str().map(str::to_owned),
                    tooltip_display: component_defaults
                        .get(name.as_str())
                        .and_then(|c| c.get(&"minecraft:tooltip_display".into()))
                        .cloned(),
                    glider: c["minecraft:glider"].is_object(),
                    swappable: c["minecraft:equippable"]["swappable"]
                        .as_bool()
                        .unwrap_or(true),
                    equip_dispensable: c["minecraft:equippable"]["dispensable"]
                        .as_bool()
                        .unwrap_or(true),
                    equip_damage_on_hurt: c["minecraft:equippable"]["damage_on_hurt"]
                        .as_bool()
                        .unwrap_or(true),
                    equip_allowed: match &c["minecraft:equippable"]["allowed_entities"] {
                        Value::String(spec) => Some(entity_spec(&entity_tags, spec)),
                        Value::Array(list) => Some(
                            list.iter()
                                .filter_map(Value::as_str)
                                .flat_map(|spec| entity_spec(&entity_tags, spec))
                                .collect(),
                        ),
                        _ => None,
                    },
                    equip_sound: c["minecraft:equippable"]["equip_sound"]
                        .as_str()
                        .map(str::to_owned),
                    equip_on_interact: c["minecraft:equippable"]["equip_on_interact"]
                        .as_bool()
                        .unwrap_or(false),
                    jukebox_song: c["minecraft:jukebox_playable"].as_str().map(str::to_owned),
                    dye: c["minecraft:dye"].as_str().map(str::to_owned),
                    cushion_color: c["minecraft:cushion/color"].as_str().map(str::to_owned),
                    block_transformer: c["minecraft:block_transformer"].as_str().map(str::to_owned),
                    bundle: c.get("minecraft:bundle_contents").is_some(),
                    components: c
                        .as_object()
                        .map(|c| c.keys().cloned().collect())
                        .unwrap_or_default(),
                    entity_data: c
                        .get("minecraft:entity_data")
                        .filter(|v| v.is_object())
                        .map(horizon_client_core::scoreboard::json_to_tag),
                    custom_components: c
                        .as_object()
                        .into_iter()
                        .flatten()
                        .filter(|(name, _)| !name.starts_with("minecraft:"))
                        .map(|(name, value)| {
                            (
                                name.clone(),
                                horizon_client_core::scoreboard::json_to_tag(value),
                            )
                        })
                        .collect(),
                    crafting_remainder: CRAFT_REMAINDERS
                        .iter()
                        .find(|(item, _)| *item == name)
                        .map(|(_, rest)| (*rest).to_owned())
                        .or_else(|| mod_remainders.get(name).cloned()),
                    template: mod_templates.get(name).map(|t| Arc::from(t.as_str())),
                    // Resource tables record no required features (vanilla default when empty).
                    required_features: Vec::new(),
                    villager_food: c["minecraft:villager_food"]["nutrition"]
                        .as_i64()
                        .map(|n| n as i32),
                    use_speed: c["minecraft:use_effects"]["speed_multiplier"]
                        .as_f64()
                        .unwrap_or(0.2) as f32,
                    can_sprint: c["minecraft:use_effects"]["can_sprint"]
                        .as_bool()
                        .unwrap_or(false),
                    interact_vibrations: c["minecraft:use_effects"]["interact_vibrations"]
                        .as_bool()
                        .unwrap_or(true),
                    blocks_attacks: BlocksAttacks::parse(&c["minecraft:blocks_attacks"]),
                    arm_pose: mod_arm_poses.get(name).copied(),
                    shrink_after_ticks: timed_items.get(name).copied(),
                    disable_blocking_seconds: c["minecraft:weapon"]["disable_blocking_for_seconds"]
                        .as_f64()
                        .unwrap_or(0.0) as f32,
                    weapon_damage: c["minecraft:weapon"].is_object().then(|| {
                        c["minecraft:weapon"]["item_damage_per_attack"]
                            .as_u64()
                            .unwrap_or(1) as u32
                    }),
                    equip_asset: c["minecraft:equippable"]["asset_id"]
                        .as_str()
                        .map(str::to_owned),
                    equip_camera_overlay: c["minecraft:equippable"]["camera_overlay"]
                        .as_str()
                        .map(str::to_owned),
                    equip_slot: c["minecraft:equippable"]["slot"]
                        .as_str()
                        .map(str::to_owned),
                    modifiers: c["minecraft:attribute_modifiers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|m| {
                            Some(crate::item_data::ModifierRow::new(
                                m["type"].as_str()?,
                                m["id"].as_str()?,
                                m["amount"].as_f64()?,
                                m["operation"].as_str().unwrap_or("add_value"),
                                m["slot"].as_str().unwrap_or("any"),
                            ))
                        })
                        .collect(),
                    fuel: c
                        .get("minecraft:cooking_fuel")
                        .map(|f| (f["burn_time"].clone(), f["speed_multiplier"].clone())),
                    brewing_fuel: c
                        .get("minecraft:brewing_fuel")
                        .map(|f| (f["uses"].clone(), f["speed_multiplier"].clone())),
                    compostable: c.get("minecraft:compostable").map(|f| f["layers"].clone()),
                    remainder: c["minecraft:use_remainder"]["id"]
                        .as_str()
                        .or(c["minecraft:crafting_remainder"]["id"].as_str())
                        .or(c["minecraft:crafting_remainder"].as_str())
                        .map(str::to_owned),
                    attack_damage: modifier("minecraft:attack_damage"),
                    attack_speed: modifier("minecraft:attack_speed"),
                },
            );
            if let Some(parsed) = c
                .get("minecraft:mob_visibility")
                .and_then(|v| parse_mob_visibility(v, &entity_tags))
            {
                mob_visibility.insert(id.clone(), Arc::new(parsed));
            }
            order.push(id);
        }
        // Every loot table, keyed by its id (blocks/stone, entities/sheep/white,
        // gameplay/chicken_lay, shearing/sheep/red...), of every namespace
        // (content mods' tables, docs/modpacks.md), with the packs' over the
        // game's own: one map with the loot data of the same root and packs.
        let loot = horizon_world::loot::shared_tables(root, overlay)?;
        let global_loot_modifiers =
            horizon_world::loot::load_global_loot_modifiers(root, overlay, &loot);
        let predicates = horizon_world::loot::load_predicates(root, overlay)?;
        let registry_order = registry_order(root, &order);
        let enchantments = Arc::new(crate::enchant::Enchantments::load_with_kept(
            root, overlay, defaults, kept,
        )?);
        let stew_holders = Arc::new(crate::flowers::SuspiciousStewHolders::load_with_bindings(
            root, bindings,
        )?);
        let mut table = Self {
            items: Arc::new(items),
            block_items: Default::default(),
            stew_holders,
            component_registry: ingredient_defaults::component_registry(
                root,
                &enchantments,
                &entity_tags,
            )?,
            component_defaults,
            mob_visibility,
            order,
            registry_order,
            block_tags: Default::default(),
            item_tags: Default::default(),
            fluid_tags: Default::default(),
            tag_registries: [false; 3],
            item_tag_order: Default::default(),
            block_tag_order: Default::default(),
            fluid_tag_order: Default::default(),
            biome_tag_order: load_tag_lists(root, "worldgen/biome", overlay)?,
            structure_tag_order: load_tag_lists(root, "worldgen/structure", overlay)?,
            potion_tag_order: load_tag_lists(root, "potion", overlay)?,
            shared_loot: Default::default(),
            entity_type_tags: Arc::new(entity_tags),
            entity_type_tag_order: entity_tag_order,
            entity_type_tags_available: true,
            block_entity_type_tags: Arc::new(block_entity_tags),
            block_entity_type_tag_order: block_entity_tag_order,
            block_entity_type_tags_available: true,
            loot,
            global_loot_modifiers,
            predicates: Arc::new(predicates),
            songs: load_songs(root, overlay),
            instruments: load_instruments(root, overlay),
            instrument_tag_order: load_tag_lists(root, "instrument", overlay)?,
            enchantments,
        };
        table.load_registry_tags(root, overlay)?;
        Ok(table)
    }

    /// Build membership and ordered queries from one binding per registry.
    pub(super) fn load_registry_tags(&mut self, root: &Path, overlay: &PackOverlay) -> Result<()> {
        for (registry, kind) in [
            (TagRegistry::Block, "block"),
            (TagRegistry::Item, "item"),
            (TagRegistry::Fluid, "fluid"),
        ] {
            self.set_tags(registry, load_tag_lists(root, kind, overlay)?);
        }
        Ok(())
    }
}
