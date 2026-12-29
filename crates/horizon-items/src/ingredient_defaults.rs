//! Tag-only item table construction.
use super::*;
impl Items {
    /// Only the block and item tags (and the enchantment registry, which the
    /// station rules and loot functions are built from), for tools that need
    /// tag membership.
    pub fn tags_only(root: &Path, overlay: &PackOverlay, defaults: &ItemDefaults) -> Result<Self> {
        let enchantments = Arc::new(crate::enchant::Enchantments::load_with(
            root, overlay, defaults,
        )?);
        let entity_type_tag_order = load_tag_lists(root, "entity_type", overlay)?;
        let entity_type_tags = tag_sets(&entity_type_tag_order);
        let block_entity_type_tag_order = load_tag_lists(root, "block_entity_type", overlay)?;
        let block_entity_type_tags = tag_sets(&block_entity_type_tag_order);
        let mut items = Self {
            items: Default::default(),
            block_items: Default::default(),
            stew_holders: Arc::new(crate::flowers::SuspiciousStewHolders::load(root)?),
            component_registry: component_registry(root, &enchantments, &entity_type_tags)?,
            component_defaults: component_defaults(defaults)?,
            mob_visibility: HashMap::new(),
            order: Vec::new(),
            registry_order: Vec::new(),
            block_tags: Default::default(),
            item_tags: Default::default(),
            fluid_tags: Default::default(),
            tag_registries: [false; 3],
            item_tag_order: Default::default(),
            block_tag_order: Default::default(),
            fluid_tag_order: Default::default(),
            biome_tag_order: load_tag_lists(root, "worldgen/biome", overlay)?,
            structure_tag_order: load_tag_lists(root, "worldgen/structure", overlay)?,
            shared_loot: Default::default(),
            potion_tag_order: load_tag_lists(root, "potion", overlay)?,
            entity_type_tags: Arc::new(entity_type_tags),
            entity_type_tag_order,
            entity_type_tags_available: true,
            block_entity_type_tags: Arc::new(block_entity_type_tags),
            block_entity_type_tag_order,
            block_entity_type_tags_available: true,
            loot: Default::default(),
            global_loot_modifiers: Default::default(),
            predicates: Default::default(),
            songs: HashMap::new(),
            instruments: HashMap::new(),
            instrument_tag_order: load_tag_lists(root, "instrument", overlay)?,
            enchantments,
        };
        items.load_registry_tags(root, overlay)?;
        load_component_damage_registry(root, overlay, &mut items)?;
        Ok(items)
    }

    /// Bind ingredient codecs to the world's frozen damage registry and reloaded tags.
    /// Do this before preparing recipes, alongside binding item damage predicates.
    pub fn bind_component_damage_catalog(
        &mut self,
        catalog: &horizon_world::damage_source::Catalog,
    ) {
        let mut ids: Vec<_> = catalog
            .entries()
            .map(|(_, entry)| entry.name.clone())
            .collect();
        ids.sort();
        let registry = Arc::make_mut(&mut self.component_registry);
        registry.by_registry.insert(
            "minecraft:damage_type".into(),
            horizon_client_core::registries::RegistryIds {
                ids,
                tags: catalog.tags().map(str::to_owned).collect(),
            },
        );
    }

    /// Bind a synced `minecraft:damage_type` registry and its tags (for a connected client).
    pub fn bind_damage_registry(
        &mut self,
        mut ids: Vec<String>,
        damage_tags: HashMap<String, HashSet<String>>,
    ) {
        ids.sort();
        ids.dedup();
        let tags = damage_tags.keys().cloned().collect();
        let registry = Arc::make_mut(&mut self.component_registry);
        registry.by_registry.insert(
            "minecraft:damage_type".into(),
            horizon_client_core::registries::RegistryIds { ids, tags },
        );
        Arc::make_mut(&mut self.enchantments).damage_tags = damage_tags;
    }

    /// Whether `damage_type` is in the damage type tag `tag` (`DamageSource.is(TagKey)`).
    /// `None` if no damage type registry is bound or `damage_type` is not in it; `Some(false)`
    /// for a tag no data defines.
    pub fn damage_type_in_tag(&self, damage_type: &str, tag: &str) -> Option<bool> {
        let registry = self
            .component_registry
            .by_registry
            .get("minecraft:damage_type")?;
        if !registry.ids.iter().any(|id| id == damage_type) {
            return None;
        }
        Some(
            self.enchantments
                .damage_tags
                .get(tag)
                .is_some_and(|members| members.contains(damage_type)),
        )
    }
}

/// Standalone catalogs have no world-owned snapshot; load their complete pack registry.
pub(super) fn load_component_damage_registry(
    root: &Path,
    overlay: &PackOverlay,
    items: &mut Items,
) -> Result<()> {
    if root.join("damage-catalog.json").exists() {
        let catalog = horizon_world::damage_source::Catalog::load(root, overlay)?;
        items.bind_component_damage_catalog(&catalog);
    }
    Ok(())
}

/// Preserve the exact loaded prototype, including native default-component changes.
/// Equal prototypes are one allocation: the server's, the window's and world generation's item
/// tables each build them, and each copy holds several MiB.
pub(super) fn component_defaults(
    defaults: &ItemDefaults,
) -> Result<Arc<HashMap<String, horizon_core::nbt::Compound>>> {
    type Prototypes = HashMap<String, horizon_core::nbt::Compound>;
    static SHARED: std::sync::Mutex<(u64, std::sync::Weak<Prototypes>)> =
        std::sync::Mutex::new((0, std::sync::Weak::new()));
    let generation = defaults.generation();
    let convert = |id: &str, value: &Value| -> Result<horizon_core::nbt::Compound> {
        let object = value
            .as_object()
            .ok_or_else(|| format!("{id}: component prototype is not an object"))?;
        Ok(horizon_core::json_nbt::json_to_compound(object)?)
    };
    // An immutable snapshot can answer immediately. A different load can
    // still agree after mod hooks. Check one compound at a time outside the
    // lock instead of holding two whole tables to compare them.
    let matches = |kept: &Prototypes| -> Result<bool> {
        if kept.len() != defaults.entries().len() {
            return Ok(false);
        }
        for (id, value) in defaults.entries() {
            if kept.get(id) != Some(&convert(id, value)?) {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let (previous, weak) = SHARED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(kept) = weak.upgrade() {
        if previous == generation {
            return Ok(kept);
        }
        if matches(&kept)? {
            let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
            if shared.1.ptr_eq(&weak) {
                shared.0 = generation;
            }
            return Ok(kept);
        }
    }
    let built: HashMap<_, _> = defaults
        .entries()
        .iter()
        .map(|(id, value)| Ok((id.clone(), convert(id, value)?)))
        .collect::<Result<_>>()?;
    // Another loader may have published the same table in the meantime.
    let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(kept) = shared.1.upgrade()
        && *kept == built
    {
        shared.0 = generation;
        return Ok(kept);
    }
    let built = Arc::new(built);
    *shared = (generation, Arc::downgrade(&built));
    Ok(built)
}

#[test]
fn a_new_item_snapshot_cannot_reuse_an_outdated_component() {
    let root = std::env::temp_dir().join(format!("horizon-prototypes-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("items.json");
    let load = |data: &str| {
        std::fs::write(&path, data).unwrap();
        horizon_world::item_defaults::read(&root).unwrap()
    };
    let first = load(r#"{"test:item":{"test:value":1}}"#);
    let original = component_defaults(&first).unwrap();
    let second = load(r#"{"test:item":{"test:value":2}}"#);
    let changed = component_defaults(&second).unwrap();
    assert_ne!(original["test:item"], changed["test:item"]);
    assert_eq!(component_defaults(&first).unwrap(), original);
    assert_eq!(component_defaults(&second).unwrap(), changed);
    assert!(component_defaults(&load(r#"{"test:item":false}"#)).is_err());
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}

/// Catalogs also need Block.getItem for block-tag ingredients, without full block facts.
pub(super) fn block_items(root: &Path) -> Result<HashMap<String, String>> {
    #[derive(serde::Deserialize)]
    struct Registry {
        defaults: HashMap<String, usize>,
    }
    #[derive(serde::Deserialize)]
    struct Gameplay {
        states: Vec<State>,
    }
    #[derive(serde::Deserialize)]
    struct State {
        item: Option<String>,
    }
    // Whole files, parsed from memory: `from_reader` reads the 65 MB a byte at a
    // time, which made this the longest step of the join's recipe sync.
    let read = |name: &str| match fs::read(root.join(name)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
    let (Some(registry), Some(gameplay)) = (read("facts.json")?, read("gameplay-facts.json")?)
    else {
        return Ok(HashMap::new());
    };
    let registry: Registry = serde_json::from_slice(&registry)?;
    let gameplay: Gameplay = serde_json::from_slice(&gameplay)?;
    registry
        .defaults
        .into_iter()
        .map(|(block, state)| {
            let item = gameplay
                .states
                .get(state)
                .ok_or("block default state is missing gameplay facts")?
                .item
                .as_deref()
                .unwrap_or("minecraft:air");
            Ok((block, item.to_owned()))
        })
        .collect()
}

/// Registry metadata used by ingredient component codecs at the load boundary.
pub(super) fn component_registry(
    root: &Path,
    enchantments: &crate::enchant::Enchantments,
    entity_tags: &HashMap<String, HashSet<String>>,
) -> Result<Arc<horizon_client_core::registries::Registries>> {
    let mut registry = horizon_client_core::registries::Registries::default();
    let path = root.join("command-registries.json");
    if path.exists() {
        registry.fill_from_export(&serde_json::from_slice(&fs::read(path)?)?);
    }
    let path = root.join("registries.json");
    if path.exists() {
        let json: Value = serde_json::from_slice(&fs::read(path)?)?;
        if let Some(entries) = json["minecraft:data_component_type"]["entries"].as_object() {
            registry
                .by_registry
                .entry("minecraft:data_component_type".into())
                .or_default()
                .ids = entries.keys().cloned().collect();
        }
    }
    registry.set_enchantment_ids(
        enchantments
            .list
            .iter()
            .map(|entry| entry.id.to_string())
            .collect(),
    );
    // The prepared entity table includes content-mod types, unlike a vanilla-only
    // command export. Re-read it for each catalog/load, including pack reload.
    let path = root.join("entity-types.json");
    let entity_ids = match fs::read(&path) {
        Ok(bytes) => {
            let rows: serde_json::Map<String, Value> = serde_json::from_slice(&bytes)?;
            Some(
                rows.keys()
                    .map(|name| {
                        horizon_core::identifier::Identifier::parse(name).map(|id| id.to_string())
                    })
                    .collect::<std::result::Result<Vec<_>, _>>()?,
            )
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let entity_ids = entity_ids.unwrap_or_else(|| registry.ids("minecraft:entity_type").to_vec());
    let entities = registry
        .by_registry
        .entry("minecraft:entity_type".into())
        .or_default();
    entities.ids = entity_ids;
    entities.ids.sort();
    entities.ids.dedup();
    // These are the current merged pack tags, not the export's stale tag names.
    entities.tags = entity_tags.keys().cloned().collect();
    entities.tags.sort();
    // The command export is vanilla-only. World recipe loads bind their active
    // frozen catalog; standalone catalogs load the full pack/mod catalog above.
    registry.damage_types.clear();
    registry.by_registry.insert(
        "minecraft:damage_type".into(),
        horizon_client_core::registries::RegistryIds::default(),
    );
    Ok(Arc::new(registry))
}
