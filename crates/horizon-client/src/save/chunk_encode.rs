use super::*;

impl SaveTables {
    pub fn new(assets: &crate::assets::Assets) -> Self {
        let registry = &assets.registry;
        let mut block_names: Vec<String> = Vec::new();
        let mut default_state = Vec::with_capacity(registry.len());
        for id in 0..registry.len() {
            let state = registry
                .state(BlockStateId(id as u32))
                .expect("registry state");
            if block_names.last() != Some(&state.name) {
                block_names.push(state.name.clone());
            }
            default_state
                .push(registry.default_state(&state.name) == Some(BlockStateId(id as u32)));
        }
        let block_ids = block_names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.clone(), i as u16))
            .collect();
        Self {
            block_names,
            block_ids,
            default_state,
            block_entity: Vec::new(),
            component_registry: None,
            component_items: HashSet::new(),
            component_item_tags: Default::default(),
            saved_items: Default::default(),
            heightmaps: assets.properties.clone(),
            air: registry.default_state("minecraft:air").map_or(0, |s| s.0),
            poi: (0..registry.len())
                .map(|id| {
                    registry
                        .state(BlockStateId(id as u32))
                        .and_then(horizon_world::poi::poi_type)
                })
                .collect(),
        }
    }
    /// Tables with only the heightmaps' state facts, for tests.
    #[cfg(test)]
    pub(crate) fn for_heightmaps(heightmaps: crate::assets::Properties) -> Self {
        Self {
            block_names: Vec::new(),
            block_ids: HashMap::new(),
            default_state: Vec::new(),
            block_entity: Vec::new(),
            component_registry: None,
            component_items: HashSet::new(),
            component_item_tags: Default::default(),
            saved_items: Default::default(),
            heightmaps,
            air: 0,
            poi: Vec::new(),
        }
    }
    pub fn with_component_registry(
        mut self,
        registry: Arc<Registries>,
        pack_items: impl IntoIterator<Item = String>,
    ) -> Self {
        self.component_items = registry
            .ids("minecraft:item")
            .iter()
            .cloned()
            .chain(pack_items)
            .collect();
        self.component_registry = Some(registry);
        self
    }
    /// Publish the world's registry, with its packs and mods: the items read
    /// from now on leave out what it cannot decode (`ItemStack.CODEC`,
    /// `saved_items::drop_undecodable`). Until then, and when converting a
    /// world without opening it, saved items stay as they are.
    pub fn install_saved_item_registry(&self, registry: Arc<Registries>) {
        *self
            .saved_items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(registry);
    }
    pub(super) fn saved_item_registry(&self) -> Option<Arc<Registries>> {
        self.saved_items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
    /// Publish the live tag table for chunk reads in this world.
    pub fn install_component_item_tags(&self, tags: &[String]) {
        *self
            .component_item_tags
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(Arc::new(tags.iter().cloned().collect()));
    }
    /// Which states carry a block entity (`BlockFacts`), to drop entries for
    /// unknown block entities whose block is gone.
    pub fn with_block_entities(mut self, facts: &crate::blocks::BlockFacts) -> Self {
        self.block_entity = facts.states.iter().map(|s| s.block_entity).collect();
        self
    }
}

pub(super) fn tick_list(ticks: &[SavedTick], name: impl Fn(u32) -> Option<String>) -> Tag {
    Tag::List(
        ticks
            .iter()
            .filter_map(|t| {
                Some(Tag::compound([
                    ("i", string(&name(t.kind.0)?)),
                    ("x", Tag::Int(t.pos.x)),
                    ("y", Tag::Int(t.pos.y)),
                    ("z", Tag::Int(t.pos.z)),
                    ("t", Tag::Int(t.delay)),
                    ("p", Tag::Int(t.priority as i32)),
                ]))
            })
            .collect(),
    )
}

pub(super) fn fluid_name(kind: u32) -> Option<String> {
    use horizon_world::fluid::FluidKind;
    match FluidKind::from_tick_id(kind)? {
        FluidKind::Empty => None,
        fluid => Some(fluid.name().to_owned()),
    }
}

/// A record's `free_tickets` from the POI file the chunk had, while the same
/// POI is still there: a bed or job site a villager claimed stays claimed.
pub(super) fn keep_claims(saved: &mut NamedTag, old: &NamedTag) {
    let key = |r: &Tag| match (r.get("pos"), text(r.get("type"))) {
        (Some(Tag::IntArray(pos)), Some(kind)) => Some((pos.clone(), kind)),
        _ => None,
    };
    let mut claims = HashMap::new();
    if let Some(Tag::Compound(sections)) = old.tag.get("Sections") {
        for section in sections.values() {
            if let Some(Tag::List(records)) = section.get("Records") {
                for r in records {
                    if let Some(k) = key(r) {
                        claims.insert(k, number(r.get("free_tickets")).unwrap_or(0) as i32);
                    }
                }
            }
        }
    }
    let Tag::Compound(root) = &mut saved.tag else {
        return;
    };
    let Some(Tag::Compound(sections)) = root.get_mut(&"Sections".into()) else {
        return;
    };
    for section in sections.values_mut() {
        let Tag::Compound(section) = section else {
            continue;
        };
        let Some(Tag::List(records)) = section.get_mut(&"Records".into()) else {
            continue;
        };
        for r in records {
            let Some(&tickets) = key(r).and_then(|k| claims.get(&k)) else {
                continue;
            };
            if let Tag::Compound(r) = r {
                if tickets == 0 {
                    r.remove(&"free_tickets".into());
                } else {
                    r.insert("free_tickets".into(), Tag::Int(tickets));
                }
            }
        }
    }
}
pub(super) fn poi_root(sections: Compound) -> NamedTag {
    NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ("Sections", Tag::Compound(sections)),
        ]),
    }
}

/// A column's sections as `Heightmap.primeHeightmaps` reads them.
pub(super) struct HeightmapView<'a> {
    sections: &'a [Arc<Section>],
    /// The minimum Y of `sections[0]`.
    column_min_y: i32,
    tables: &'a SaveTables,
    min_y: i32,
    height: i32,
}
impl HeightmapChunk for HeightmapView<'_> {
    type State = crate::assets::StateFacts;
    fn min_y(&self) -> i32 {
        self.min_y
    }
    fn height(&self) -> i32 {
        self.height
    }
    fn highest_section_y(&self) -> i32 {
        let top = self
            .sections
            .iter()
            .rposition(|s| !s.is_uniform(self.tables.air))
            .unwrap_or(0);
        self.column_min_y + top as i32 * 16
    }
    fn block_state(&self, x: i32, y: i32, z: i32) -> Self::State {
        // Chunk.get: no block outside the sections.
        let state = usize::try_from((y - self.column_min_y) >> 4)
            .ok()
            .and_then(|s| self.sections.get(s))
            .map_or(0, |s| s.get(crate::chunk::index(x, y, z)));
        self.tables.heightmaps.heightmap_state(BlockStateId(state))
    }
    fn uniform_section(&self, section_y: i32) -> Option<Self::State> {
        let section = self.section(section_y);
        let state = section.map_or(Some(0), |s| s.blocks.uniform())?;
        Some(self.tables.heightmaps.heightmap_state(BlockStateId(state)))
    }
    fn section_palette_ids<'a>(
        &'a self,
        section_y: i32,
        palette: &mut Vec<Self::State>,
    ) -> Option<SectionIds<'a>> {
        let blocks = &self.section(section_y)?.blocks;
        let list = blocks.palette()?;
        // Warm (compressed) words are read block by block.
        let Cow::Borrowed(words) = blocks.words_cow() else {
            return None;
        };
        palette.clear();
        palette.extend(
            list.iter()
                .map(|&id| self.tables.heightmaps.heightmap_state(BlockStateId(id))),
        );
        Some(SectionIds::Packed {
            bits: blocks.bits(),
            words,
        })
    }
}
impl<'a> HeightmapView<'a> {
    fn section(&self, section_y: i32) -> Option<&'a Section> {
        let index = usize::try_from((section_y - self.column_min_y) >> 4).ok()?;
        self.sections.get(index).map(|s| &**s)
    }
}
/// Heightmaps kept after world generation (`ChunkStatus.FULL.heightmapsAfter`).
pub(super) fn heightmaps(chunk: &Chunk, tables: &SaveTables, shape: LevelShape) -> Tag {
    let kinds = [
        HeightmapType::WorldSurface,
        HeightmapType::OceanFloor,
        HeightmapType::MotionBlocking,
        HeightmapType::MotionBlockingNoLeaves,
    ];
    let mut maps: Vec<Heightmap> = kinds
        .iter()
        .filter_map(|k| Heightmap::new(*k, shape.min_y, shape.height).ok())
        .collect();
    let view = HeightmapView {
        sections: &chunk.sections,
        column_min_y: chunk.min_y(),
        tables,
        min_y: shape.min_y,
        height: shape.height,
    };
    let mut refs: Vec<&mut Heightmap> = maps.iter_mut().collect();
    if Heightmap::prime(&view, &mut refs).is_err() {
        return Tag::Compound(Compound::new());
    }
    Tag::compound(maps.iter().map(|m| {
        (
            m.kind().name(),
            Tag::LongArray(m.raw_data().iter().map(|&w| w as i64).collect()),
        )
    }))
}
/// The client heightmaps of a column's sections (from `column_min_y`), in a
/// level from `min_y`, `height` blocks high.
pub fn client_heightmaps_in(
    sections: &[Arc<Section>],
    column_min_y: i32,
    tables: &SaveTables,
    min_y: i32,
    height: i32,
) -> Vec<(i32, Vec<i64>)> {
    let kinds = [
        (1, HeightmapType::WorldSurface),
        (4, HeightmapType::MotionBlocking),
        (5, HeightmapType::MotionBlockingNoLeaves),
    ];
    let mut maps: Vec<(i32, Heightmap)> = kinds
        .iter()
        .filter_map(|(id, k)| Heightmap::new(*k, min_y, height).ok().map(|m| (*id, m)))
        .collect();
    let view = HeightmapView {
        sections,
        column_min_y,
        tables,
        min_y,
        height,
    };
    let mut refs: Vec<&mut Heightmap> = maps.iter_mut().map(|(_, m)| m).collect();
    if Heightmap::prime(&view, &mut refs).is_err() {
        return Vec::new();
    }
    maps.iter()
        .map(|(id, m)| (*id, m.raw_data().iter().map(|&w| w as i64).collect()))
        .collect()
}
/// Vanilla light layer (nibbles, index y<<8|z<<4|x, low nibble first).
pub(super) fn nibbles(light: &Light, sky: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(2048);
    light.extend_layer(sky, &mut out);
    out
}

pub fn encode(chunk: &Chunk, registry: &BlockRegistry, biomes: &Biomes) -> NamedTag {
    encode_with(chunk, registry, biomes, None, LevelShape::OVERWORLD)
}

/// [`encode_with`] for a save of `SaveDir`: an old chunk whose blending data
/// the generation calculated saves it (`BlendingData.pack`), when the record
/// it was loaded from has the same section range; otherwise `blending_data`
/// stays as it was loaded.
pub(super) fn encode_saved(
    chunk: &Chunk,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
    blending: Option<&BlendingData>,
    caches: SaveCaches<'_>,
) -> NamedTag {
    let mut root = crate::lan::provenance::maybe_disk_codec(caches.provenance, || {
        let mut caches = caches;
        // A revision compares stack values, which deliberately ignore their IDs.
        if caches.provenance {
            caches.block_entities = None;
        }
        encode_with_palette_cache(chunk, registry, biomes, tables, shape, caches)
    });
    if let Some(data) = blending {
        put_calculated_blending(&mut root, data);
    }
    root
}
pub(super) fn put_calculated_blending(root: &mut NamedTag, data: &BlendingData) {
    let Tag::Compound(map) = &mut root.tag else {
        return;
    };
    let Some(saved) = map.get(&"blending_data".into()) else {
        return;
    };
    let (min_section, max_section, heights) = data.pack();
    if saved.get("min_section") != Some(&Tag::Int(min_section))
        || saved.get("max_section") != Some(&Tag::Int(max_section))
    {
        return;
    }
    let mut fields = vec![
        ("min_section", Tag::Int(min_section)),
        ("max_section", Tag::Int(max_section)),
    ];
    if let Some(heights) = heights {
        fields.push((
            "heights",
            Tag::List(heights.iter().map(|h| Tag::Float(h.to_bits())).collect()),
        ));
    }
    map.insert("blending_data".into(), Tag::compound(fields));
}
/// The chunk NBT vanilla's `SerializableChunkData.write` produces for a full
/// chunk in a level of `shape`.
pub fn encode_with(
    chunk: &Chunk,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
) -> NamedTag {
    encode_with_palette_cache(
        chunk,
        registry,
        biomes,
        tables,
        shape,
        SaveCaches::default(),
    )
}

/// Which of the lists a chunk's `SaveTables` allow its root gets.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Lists {
    None,
    /// The heightmaps; the caller writes the ticks and sections ([`Record::with_bytes`]).
    Heightmaps,
    #[default]
    All,
}

/// The caches a `SaveDir` lends its chunk encoder; none for a one-off encode.
#[derive(Clone, Copy, Default)]
pub(super) struct SaveCaches<'a> {
    pub(super) lists: Lists,
    pub(super) palettes: Option<&'a Arc<SavedPaletteBudget>>,
    pub(super) block_entities: Option<&'a block_entity_cache::BlockEntityCache>,
    pub(super) provenance: bool,
}

/// A modelled block entity as a chunk save writes it, before the per-save
/// overlays: its encoding with `name`, over the `source` it was loaded with.
pub(super) fn saved_block_entity(
    p: (i32, i32, i32),
    e: &crate::containers::BlockEntity,
    block: &str,
    name: Option<&Tag>,
    source: Option<&Tag>,
) -> Tag {
    let mut current = block_entity_encode::encode(p, e, block);
    if let Some(name) = name
        && let Tag::Compound(map) = &mut current
    {
        map.insert("CustomName".into(), name.clone());
    }
    let source = source
        .filter(|tag| crate::block_entity_nbt::id(tag) == crate::block_entity_nbt::id(&current));
    let fresh = source.is_none();
    let merged = match source {
        Some(original) => {
            let decoded = decode_block_entity(original);
            let loaded = decoded.as_ref().map_or_else(
                || current.clone(),
                |(q, loaded_entity)| {
                    let mut loaded = block_entity_encode::encode(*q, loaded_entity, block);
                    if !matches!(
                        loaded_entity,
                        crate::containers::BlockEntity::Banner(_)
                            | crate::containers::BlockEntity::Sign(_)
                            | crate::containers::BlockEntity::Mod(_)
                    ) && let Some(name) = original
                        .get("CustomName")
                        .and_then(crate::block_entity_nbt::component)
                        && let Tag::Compound(map) = &mut loaded
                    {
                        // BaseContainerBlockEntity.loadAdditional: the
                        // external name is also part of the loaded model.
                        // Its removal must win over the source overlay.
                        map.insert("CustomName".into(), name);
                    }
                    loaded
                },
            );
            // `LevelChunk.getBlockEntityNbtForSaving`: an entity its chunk
            // kept packed (`keepPacked`, never unpacked) saves a copy of its
            // saved tag with `keepPacked` true, load-only and unmodelled
            // fields included. An entity the game changed since loading
            // saves decoded instead. The change test compares the models,
            // not only their encodings: the encode never writes every model
            // field (a brushable's `hit_direction`, which brushing sets), so
            // an encoded-tag match alone would resave a brushed entity's
            // stale packed tag. `BlockEntity` has no `PartialEq`; the Debug
            // forms are compared, and a mismatch (e.g. a map's iteration
            // order) only falls back to the decoded save. The provenance
            // (disk-codec) save re-encodes items from the models, so it
            // keeps the decoded form.
            if current == loaded
                && !horizon_core::provenance::in_disk_codec()
                && crate::entity_nbt::flag(original, "keepPacked")
                && decoded.as_ref().is_some_and(|(_, loaded_entity)| {
                    format!("{loaded_entity:?}") == format!("{e:?}")
                })
                && let Tag::Compound(map) = original
            {
                let mut packed = map.clone();
                packed.insert("keepPacked".into(), Tag::Byte(1));
                return Tag::Compound(packed);
            }
            merge_block_entity(original, &loaded, &current)
        }
        None => current,
    };
    // A fresh encode has no source NBT to preserve: for a chest or furnace whose
    // stacks all survive canonical validation unchanged it already is the tag
    // canonical rebuilds, and that rebuild is skipped.
    if fresh && fresh_encode_is_canonical(e, &merged, name) {
        merged
    } else {
        crate::block_entity_nbt::canonical(&merged).unwrap_or(merged)
    }
}

/// Whether a fresh chest/furnace encode (with `name` inserted as `CustomName`) is
/// already the tag `block_entity_nbt::canonical` would rebuild: their canonical
/// arms re-derive only the fields the encoder writes, with the same values, when
/// every stack passes `stack()` unchanged (a non-air id, a count in 1..=99, a
/// non-empty components patch) in a slot the container has, the entry holds no key
/// canonical would drop, and the name is a component canonical keeps as loaded.
/// Anything else returns false and takes the canonical pass.
pub(super) fn fresh_encode_is_canonical(
    e: &crate::containers::BlockEntity,
    current: &Tag,
    name: Option<&Tag>,
) -> bool {
    use crate::containers::BlockEntity;
    if horizon_core::provenance::in_disk_codec() {
        return false;
    }
    let (ids, size): (&[&str], i8) = match e {
        BlockEntity::Chest(_) => (
            &[
                "minecraft:chest",
                "minecraft:trapped_chest",
                "minecraft:barrel",
            ],
            27,
        ),
        BlockEntity::Furnace(_) => (
            &[
                "minecraft:furnace",
                "minecraft:smoker",
                "minecraft:blast_furnace",
            ],
            3,
        ),
        _ => return false,
    };
    if !ids.contains(&text(current.get("id")).as_deref().unwrap_or_default()) {
        return false;
    }
    match name {
        None | Some(Tag::String(_)) | Some(Tag::List(_)) => {}
        Some(tag @ Tag::Compound(c))
            if !(c.len() == 1 && matches!(tag.get("text"), Some(Tag::String(_)))) => {}
        Some(_) => return false,
    }
    let Some(Tag::List(items)) = current.get("Items") else {
        return false;
    };
    items.iter().all(|entry| {
        // `Tag::get` reuses a thread-local key buffer; looking the fields up
        // on the entry builds no key strings per item.
        let present = [
            entry.get("Slot"),
            entry.get("id"),
            entry.get("count"),
            entry.get("components"),
        ];
        let Tag::Compound(map) = entry else {
            return false;
        };
        if map.len() != present.iter().filter(|v| v.is_some()).count() {
            return false;
        }
        match present[0] {
            Some(Tag::Byte(slot)) if (0..size).contains(slot) => {}
            _ => return false,
        }
        match present[1] {
            Some(Tag::String(id)) => {
                let units = &id.0;
                let air = b"minecraft:air";
                if units.is_empty()
                    || (units.len() == air.len()
                        && units
                            .iter()
                            .zip(air.iter())
                            .all(|(&unit, &byte)| unit == u16::from(byte)))
                {
                    return false;
                }
            }
            _ => return false,
        }
        match present[2] {
            Some(Tag::Int(count)) if (1..=99).contains(count) => {}
            _ => return false,
        }
        match present[3] {
            None => {}
            Some(Tag::Compound(c)) if !c.is_empty() => {}
            Some(_) => return false,
        }
        true
    })
}

pub(super) fn encode_with_palette_cache(
    chunk: &Chunk,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
    caches: SaveCaches<'_>,
) -> NamedTag {
    let sections = (caches.lists != Lists::Heightmaps)
        .then(|| encode_sections(chunk, registry, biomes, tables, shape, caches.palettes));
    encode_root(
        chunk,
        sections,
        registry,
        tables,
        shape,
        caches.lists,
        caches.block_entities,
    )
}

/// The chunk NBT of [`encode_with`] without sections, heightmaps or saved tick lists.
/// A backend that stores sections and ticks in its own format keeps this beside them.
pub fn encode_rest(
    chunk: &Chunk,
    registry: &BlockRegistry,
    _biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
) -> NamedTag {
    encode_root(
        chunk,
        Some(Vec::new()),
        registry,
        tables,
        shape,
        Lists::None,
        None,
    )
}

/// [`encode_rest`] with the old chunk's calculated blending data, as [`encode_saved`] does.
pub fn encode_rest_saved(
    chunk: &Chunk,
    registry: &BlockRegistry,
    _biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
    blending: Option<&BlendingData>,
) -> NamedTag {
    encode_rest_with_cache(chunk, registry, tables, shape, blending, None)
}

impl BlockEntityCache {
    /// Encode native rest NBT, reusing tags for matching block entity revisions.
    pub fn encode_rest_saved(
        &self,
        chunk: &Chunk,
        context: &BackendContext<'_>,
        blending: Option<&BlendingData>,
    ) -> NamedTag {
        encode_rest_with_cache(
            chunk,
            context.registry,
            context.tables,
            context.shape,
            blending,
            Some(self),
        )
    }
}

pub(super) fn encode_rest_with_cache(
    chunk: &Chunk,
    registry: &BlockRegistry,
    tables: Option<&SaveTables>,
    shape: LevelShape,
    blending: Option<&BlendingData>,
    cache: Option<&BlockEntityCache>,
) -> NamedTag {
    let mut root = encode_root(
        chunk,
        Some(Vec::new()),
        registry,
        tables,
        shape,
        Lists::None,
        cache,
    );
    if let Some(data) = blending {
        put_calculated_blending(&mut root, data);
    }
    root
}

/// The sections a chunk's record has, with their `Y` and whether each light layer is written.
pub(super) fn saved_sections(
    chunk: &Chunk,
    shape: LevelShape,
) -> impl Iterator<Item = (i8, &Arc<Section>, bool, bool)> {
    // Sky layers below the highest section with light other than 15 are
    // written (even all-zero ones): vanilla derives missing layers from the
    // layer above them.
    let top_sky = chunk
        .sections
        .iter()
        .rposition(|s| s.light.any_not(0xF0, 0xF0));
    (chunk.sections.iter().enumerate()).filter_map(move |(si, section)| {
        let y = (chunk.min_y() >> 4) + si as i32;
        shape.has_section(y).then(|| {
            let block = chunk.lit && section.light.any(15);
            let sky = chunk.lit && shape.sky_light && top_sky.is_some_and(|top| si <= top + 1);
            (y as i8, section, block, sky)
        })
    })
}

pub(super) fn encode_sections(
    chunk: &Chunk,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
    palette_cache: Option<&Arc<SavedPaletteBudget>>,
) -> Vec<Tag> {
    saved_sections(chunk, shape)
        .map(|(y, section, block_light, sky_light)| {
            let (block_states, biomes_tag) =
                section_nbt::palettes(section, registry, biomes, tables, palette_cache);
            let mut entries = vec![
                ("Y", Tag::Byte(y)),
                ("block_states", block_states),
                ("biomes", biomes_tag),
            ];
            if block_light {
                entries.push(("BlockLight", Tag::ByteArray(nibbles(&section.light, false))));
            }
            if sky_light {
                entries.push(("SkyLight", Tag::ByteArray(nibbles(&section.light, true))));
            }
            Tag::compound(entries)
        })
        .collect()
}

pub(super) fn encode_root(
    chunk: &Chunk,
    sections: Option<Vec<Tag>>,
    registry: &BlockRegistry,
    tables: Option<&SaveTables>,
    shape: LevelShape,
    lists: Lists,
    block_entity_cache: Option<&block_entity_cache::BlockEntityCache>,
) -> NamedTag {
    let extras = chunk.saved.as_deref();
    let block_name = |p: &(i32, i32, i32)| -> String {
        registry
            .state(chunk.block(p.0 & 15, p.1, p.2 & 15))
            .map_or_else(String::new, |s| s.name.clone())
    };
    let mut block_entities: Vec<Tag> = chunk
        .block_entities
        .iter()
        .enumerate()
        // A mod block entity a native mod is ticking right now
        // (`tick_mod_block_entity`): its data is out of the world.
        .filter(|(_, (_, e))| !block_entity_placeholder(e))
        .map(|(index, (p, e))| {
            let block = block_name(p);
            let name = chunk
                .block_names
                .iter()
                .find(|(q, _)| q == p)
                .map(|(_, n)| n);
            let source = extras
                .and_then(|x| x.block_entity_sources.iter().find(|(q, _)| q == p))
                .map(|(_, tag)| tag);
            let inputs = block_entity_cache::Inputs {
                block: &block,
                name,
                source,
            };
            let reuse = block_entity_cache
                .zip(chunk.block_entity_revision(index))
                .filter(|_| block_entity_cache::eligible(e));
            let cached = reuse.and_then(|(cache, revision)| cache.get(*p, revision, &inputs));
            let mut saved = cached.unwrap_or_else(|| {
                let saved = saved_block_entity(*p, e, &block, name, source);
                match reuse {
                    Some((cache, revision)) => cache.put(*p, revision, &inputs, saved),
                    None => saved,
                }
            });
            if horizon_core::provenance::in_disk_codec()
                && text(saved.get("id")).as_deref() == Some("minecraft:shulker_box")
                && let Some((_, id)) = extras
                    .and_then(|extras| extras.block_stack_ids.iter().find(|(pos, _)| pos == p))
                && id.is_tracked()
                && let Tag::Compound(map) = &mut saved
            {
                map.insert(
                    horizon_core::provenance::STACK_ID_NBT_KEY.into(),
                    Tag::Long(id.raw() as i64),
                );
            }
            if let Some(limit) = source.and_then(|tag| tag.get("horizon:stack_limit"))
                && let Tag::Compound(map) = &mut saved
            {
                map.insert("horizon:stack_limit".into(), limit.clone());
            }
            if let Some((_, attachments)) =
                extras.and_then(|e| e.block_entity_attachments.iter().find(|(pos, _)| pos == p))
                && let Tag::Compound(map) = &mut saved
                && attachment_compound(map.get(&ATTACHMENTS_KEY.into())).is_ok()
            {
                let data = attachments.to_nbt();
                if data.is_empty() {
                    map.remove(&ATTACHMENTS_KEY.into());
                } else {
                    map.insert(ATTACHMENTS_KEY.into(), Tag::Compound(data));
                }
            }
            if randomizable_container(e, &block)
                && let Tag::Compound(map) = &mut saved
            {
                PendingContainerLoot::clear_tags(map);
                match extras.and_then(|x| x.pending_loot.get(p)) {
                    Some(pending) if e.slots().iter().any(Option::is_some) => {
                        map.insert("Items".into(), encode_items(e.slots()));
                        pending.write_beside_items(map);
                    }
                    Some(pending) => pending.write_tags(map),
                    None => {}
                }
            }
            saved
        })
        .collect();
    if let Some(extras) = extras {
        for raw in &extras.block_entities {
            let pos = (
                number(raw.get("x")).unwrap_or(0) as i32,
                number(raw.get("y")).unwrap_or(0) as i32,
                number(raw.get("z")).unwrap_or(0) as i32,
            );
            let state = chunk.get(pos.0 & 15, pos.1, pos.2 & 15) as usize;
            let still_there =
                tables.is_none_or(|t| t.block_entity.get(state).copied().unwrap_or(true));
            if still_there && !chunk.block_entities.iter().any(|(p, _)| *p == pos) {
                block_entities
                    .push(crate::block_entity_nbt::canonical(raw).unwrap_or_else(|| raw.clone()));
            }
        }
    }
    let mut root = extras
        .map(|e| Tag::Compound(e.root.clone()))
        .unwrap_or_else(|| Tag::Compound(Compound::new()));
    for (key, value) in [
        ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
        ("xPos", Tag::Int(chunk.x)),
        ("zPos", Tag::Int(chunk.z)),
        ("yPos", Tag::Int(shape.min_section())),
        ("status", string("minecraft:full")),
        ("LastUpdate", Tag::Long(extras.map_or(0, |e| e.last_update))),
        ("isLightOn", Tag::Byte(i8::from(chunk.lit))),
        ("block_entities", Tag::List(block_entities)),
    ] {
        put(&mut root, key, value);
    }
    if let Some(sections) = sections {
        put(&mut root, "sections", Tag::List(sections));
    }
    if let Some(Tag::Compound(map)) = Some(&mut root) {
        if let Some(extras) = extras
            && attachment_compound(map.get(&ATTACHMENTS_KEY.into())).is_ok()
        {
            let attachments = extras.attachments.to_nbt();
            if attachments.is_empty() {
                map.remove(&ATTACHMENTS_KEY.into());
            } else {
                map.insert(ATTACHMENTS_KEY.into(), Tag::Compound(attachments));
            }
        }
        map.entry("InhabitedTime".into()).or_insert(Tag::Long(0));
        map.entry("structures".into()).or_insert_with(|| {
            Tag::compound([
                ("References", Tag::Compound(Compound::new())),
                ("starts", Tag::Compound(Compound::new())),
            ])
        });
        if !chunk.structure_refs.is_empty()
            && let Some(Tag::Compound(s)) = map.get_mut(&"structures".into())
        {
            let mut refs: std::collections::BTreeMap<&str, Vec<i64>> = Default::default();
            for (id, (x, z)) in &chunk.structure_refs {
                refs.entry(id)
                    .or_default()
                    .push(i64::from(*x as u32) | i64::from(*z) << 32);
            }
            let refs: Compound = refs
                .into_iter()
                .map(|(id, v)| (id.into(), Tag::LongArray(v)))
                .collect();
            s.insert("References".into(), Tag::Compound(refs));
        }
        let starts: Compound = chunk
            .structure_starts
            .iter()
            .filter_map(|start| match start.save() {
                Some(tag) => Some((start.name.as_str().into(), tag)),
                None => {
                    log::warn!(
                        "Horizon: structure start {} not saved: one of its pieces cannot be",
                        start.name
                    );
                    None
                }
            })
            .collect();
        if !starts.is_empty()
            && let Some(Tag::Compound(s)) = map.get_mut(&"structures".into())
        {
            s.insert("starts".into(), Tag::Compound(starts));
        }
        map.entry("PostProcessing".into())
            .or_insert_with(|| Tag::List(vec![Tag::List(Vec::new()); shape.section_count()]));
    }
    if let Some(t) = tables.filter(|_| lists != Lists::None) {
        put(&mut root, "Heightmaps", heightmaps(chunk, t, shape));
        if lists == Lists::All {
            let names = |k: u32| t.block_names.get(k as usize).cloned();
            let (blocks, fluids) = extras.map_or((&[][..], &[][..]), |e| {
                (&e.block_ticks[..], &e.fluid_ticks[..])
            });
            put(&mut root, "block_ticks", tick_list(blocks, names));
            put(&mut root, "fluid_ticks", tick_list(fluids, fluid_name));
        } else if let Tag::Compound(map) = &mut root {
            // Those the chunk was loaded with.
            map.remove(&"block_ticks".into());
            map.remove(&"fluid_ticks".into());
        }
    }
    NamedTag {
        name: "".into(),
        tag: root,
    }
}

pub fn encode_proto(
    proto: &SavedProto,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
) -> NamedTag {
    let mut root = encode_with(&proto.column, registry, biomes, tables, shape);
    if let Some(noise_biomes) = &proto.noise_biomes
        && let Some(Tag::List(sections)) = root.tag.get_mut("sections")
    {
        for (index, section) in sections.iter_mut().enumerate() {
            let Tag::Compound(section) = section else {
                continue;
            };
            let Some(noise) = noise_biomes.get(index) else {
                continue;
            };
            section.insert(
                "noise_biomes".into(),
                noise.pack_nbt(None, |id| string(&biomes.saved_name(id as u16))),
            );
        }
    }
    let status = if proto.decorated {
        ChunkStatus::Features
    } else {
        ChunkStatus::Terrain
    };
    // ProtoChunk.postProcessing: one list per section, packed section offsets.
    let mut marks = vec![Vec::new(); shape.section_count()];
    for &[x, y, z] in &proto.column.postprocess {
        let section = usize::try_from((y - shape.min_y) >> 4).ok();
        if let Some(list) = section.and_then(|s| marks.get_mut(s)) {
            list.push(Tag::Short(
                ((x & 15) | (y & 15) << 4 | (z & 15) << 8) as i16,
            ));
        }
    }
    for (key, value) in [
        ("status", string(status.name())),
        ("isLightOn", Tag::Byte(0)),
        ("block_entities", Tag::List(proto.block_entities.clone())),
        ("entities", Tag::List(proto.entities.clone())),
        (
            "PostProcessing",
            Tag::List(marks.into_iter().map(Tag::List).collect()),
        ),
    ] {
        put(&mut root.tag, key, value);
    }
    if let Some(retrogen) = &proto.retrogen {
        put(&mut root.tag, "retrogen", retrogen.to_nbt());
    }
    root
}
