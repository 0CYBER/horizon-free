use super::*;

pub(super) fn read_ticks(
    tag: Option<&Tag>,
    chunk: (i32, i32),
    id: impl Fn(&str) -> Option<u32>,
) -> Vec<SavedTick> {
    let Some(Tag::List(list)) = tag else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|t| {
            let kind = id(&text(t.get("i"))?)?;
            let pos = BlockPos::new(
                number(t.get("x"))? as i32,
                number(t.get("y"))? as i32,
                number(t.get("z"))? as i32,
            );
            // SavedTick.filterTickListForChunk
            if (pos.x >> 4, pos.z >> 4) != chunk {
                return None;
            }
            Some(SavedTick {
                kind: TickTypeId(kind),
                pos,
                delay: number(t.get("t")).unwrap_or(0) as i32,
                priority: TickPriority::by_value(number(t.get("p")).unwrap_or(0) as i32),
            })
        })
        .collect()
}

pub(super) fn fluid_id(name: &str) -> Option<u32> {
    use horizon_world::fluid::FluidKind;
    FluidKind::from_name(name)
        .filter(|kind| *kind != FluidKind::Empty)
        .map(FluidKind::tick_type_id)
}

/// Root keys `encode_with` regenerates; everything else is kept as loaded.
pub(super) const GENERATED_KEYS: [&str; 17] = [
    "DataVersion",
    "xPos",
    "zPos",
    "yPos",
    "Status",
    "status",
    "retrogen",
    "below_zero_retrogen",
    "LastUpdate",
    "isLightOn",
    "sections",
    "block_entities",
    "Heightmaps",
    "block_ticks",
    "fluid_ticks",
    "entities",
    "CarvingMask",
];
// Fix 5116 rewinds even completed chunks to noise_biomes. When the
// only pending work is baking biomes, retain the target's blocks and
// decoration. Other retrogen must still go through generation.
pub(super) fn biome_upgrade(tag: &Tag) -> Option<&Tag> {
    let retro = tag.get("retrogen")?;
    let Tag::List(stages) = retro.get("statuses_to_rerun")? else {
        return None;
    };
    if matches!(stages.as_slice(), [stage] if ChunkStatus::from_nbt(stage).ok() == Some(ChunkStatus::Biomes))
        && ChunkStatus::from_nbt(tag.get("status")?).ok() == Some(ChunkStatus::NoiseBiomes)
    {
        retro.get("target_status")
    } else {
        None
    }
}

/// Whether an upgrade rewound a chunk to its noise biomes and reruns neither its terrain nor its
/// features. Nothing then makes its block biomes, so they are baked as it is read. Horizon's own
/// records are at `terrain` or later and hold them.
pub(super) fn only_biomes_to_bake(tag: &Tag) -> bool {
    tag.get("status")
        .and_then(|status| ChunkStatus::from_nbt(status).ok())
        == Some(ChunkStatus::NoiseBiomes)
        && tag
            .get("retrogen")
            .and_then(|data| BelowZeroRetrogen::from_nbt(data).ok())
            .is_some_and(|data| {
                data.reruns(ChunkStatus::Biomes)
                    && !data.reruns(ChunkStatus::Terrain)
                    && !data.reruns(ChunkStatus::Features)
            })
}

/// The status the record is at, whatever its upgrade is bound for.
pub(super) fn record_status(tag: &Tag) -> Option<String> {
    text(tag.get("status").or_else(|| tag.get("Status")))
}

pub(super) fn chunk_status(tag: &Tag) -> Option<String> {
    text(
        biome_upgrade(tag)
            .or_else(|| tag.get("status"))
            .or_else(|| tag.get("Status")),
    )
}

pub fn decode(root: &NamedTag, registry: &BlockRegistry, biomes: &Biomes) -> Option<Chunk> {
    decode_with(root, registry, biomes, None, ColumnLayout::VANILLA)
}
/// Only full chunks load here; partially generated ones (vanilla's world
/// border of proto chunks) resume generation through `decode_proto`.
pub fn decode_with(
    root: &NamedTag,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    layout: ColumnLayout,
) -> Option<Chunk> {
    let items = tables.and_then(SaveTables::saved_item_registry);
    decode_full(root, registry, biomes, tables, layout, items)
}
/// `decode_with`, reading saved items against `items`; without it they stay as saved.
pub(super) fn decode_full(
    root: &NamedTag,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    layout: ColumnLayout,
    items: Option<Arc<Registries>>,
) -> Option<Chunk> {
    if chunk_status(&root.tag).is_some_and(|s| s != "minecraft:full" && s != "full") {
        return None;
    }
    decode_column(root, registry, biomes, tables, layout, items)
}
/// A full chunk with the light saved with it (`isLightOn`), as far terrain
/// reads another client's cache of a server; `None` without its light.
pub fn decode_lit(
    root: &NamedTag,
    registry: &BlockRegistry,
    biomes: &Biomes,
    layout: ColumnLayout,
    sky_light: bool,
) -> Option<Chunk> {
    let mut chunk = decode_with(root, registry, biomes, None, layout)?;
    load_light(&root.tag, &mut chunk, sky_light);
    chunk.light_loaded.then_some(chunk)
}
/// `decode_with` whatever the chunk's status, into a chunk of `layout`
/// (sections outside it are left out).
pub(super) fn decode_column(
    root: &NamedTag,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    layout: ColumnLayout,
    items: Option<Arc<Registries>>,
) -> Option<Chunk> {
    let tag = &root.tag;
    let block_biomes = number(tag.get("DataVersion")).is_some_and(|v| v >= 5116);
    let baked = has_block_biomes(tag);
    let Tag::Int(x) = tag.get("xPos")? else {
        return None;
    };
    let Tag::Int(z) = tag.get("zPos")? else {
        return None;
    };
    let mut chunk = Chunk::with_layout(*x, *z, layout);
    decode_structure_refs(tag, &mut chunk);
    let air = registry.default_state("minecraft:air")?.0;
    let Some(Tag::List(sections)) = tag.get("sections") else {
        return Some(chunk);
    };
    for section in sections {
        let Some(y) = number(section.get("Y")) else {
            continue;
        };
        let Some(si) = layout.section_index(y as i32 * 16) else {
            continue;
        };
        if let Some(states) = section.get("block_states")
            && let Some(Tag::List(palette)) = states.get("palette")
        {
            let palette: Vec<u32> = palette
                .iter()
                .map(|p| registry.saved_state_id(p).map_or(air, |id| id.0))
                .collect();
            let target = Arc::make_mut(&mut chunk.sections[si]);
            let data = match states.get("data") {
                Some(Tag::LongArray(data)) => {
                    Some(data.iter().map(|&w| w as u64).collect::<Vec<_>>())
                }
                _ => None,
            };
            if let Ok(blocks) =
                PalettedContainer::from_packed_owned(block_strategy(), palette, data)
            {
                target.blocks = blocks;
            }
        }
        if let Some(container) = section_biomes(section, biomes, block_biomes, baked) {
            Arc::make_mut(&mut chunk.sections[si]).biomes = container;
        }
    }
    decode_after_sections(root, &mut chunk, registry, tables, items);
    Some(chunk)
}

pub(super) fn section_biomes(
    section: &Tag,
    biomes: &Biomes,
    per_block: bool,
    baked: bool,
) -> Option<PalettedContainer> {
    let noise = section.get("noise_biomes");
    match section.get("biomes") {
        Some(b) if baked || noise.is_none() => biome_palette(b, biomes, per_block),
        _ => biome_palette(noise?, biomes, false),
    }
}

/// Whether a record's block biomes were made: before its `biomes` status they are only the
/// default ones, which vanilla saves too.
pub(super) fn has_block_biomes(tag: &Tag) -> bool {
    record_status(tag)
        .and_then(|status| ChunkStatus::parse(&status).ok())
        .is_none_or(|status| status >= ChunkStatus::Biomes)
}

/// The biomes another chunk's are made from, by section Y: the noise biomes of a chunk still being
/// made, else its block biomes (`ChunkStatusTasks.makeNoiseBiomeResolver`).
pub(super) fn sampled_biomes(
    tag: &Tag,
    sections: &[Tag],
    biomes: &Biomes,
) -> Vec<(i32, PalettedContainer)> {
    let per_block = number(tag.get("DataVersion")).is_some_and(|v| v >= 5116);
    let noise = |s: &Tag| biome_palette(s.get("noise_biomes")?, biomes, false);
    let blocks = |s: &Tag| biome_palette(s.get("biomes")?, biomes, per_block);
    // A Horizon build of December 2026 saved these too high
    // (`vanillagen::noise_biomes_saved_too_high`): only the block biomes are right.
    let moved = has_block_biomes(tag)
        && sections.iter().any(|s| {
            (noise(s).zip(blocks(s)))
                .is_some_and(|(noise, blocks)| is_only_filled(&noise, |at| biome_at(&blocks, at)))
        });
    sections
        .iter()
        .filter_map(|s| {
            let noise = if moved { None } else { noise(s) };
            Some((number(s.get("Y"))? as i32, noise.or_else(|| blocks(s))?))
        })
        .collect()
}

/// Whether a section's noise biomes are only the table's first one, and its block biomes were made
/// from others. Two blocks from its sides a block takes its biome from the section's own cells.
pub(crate) fn is_only_filled(noise: &PalettedContainer, block: impl Fn([i32; 3]) -> u32) -> bool {
    let inner = || 2..14;
    noise.is_uniform(0) && inner().any(|y| inner().any(|z| inner().any(|x| block([x, y, z]) != 0)))
}

/// The biome a section's palette, of blocks or of 4x4x4 cells, has at a block.
pub(super) fn biome_at(palette: &PalettedContainer, [x, y, z]: [i32; 3]) -> u32 {
    let (shift, mask) = match palette.strategy().entries() {
        64 => (2, 3),
        _ => (0, 15),
    };
    let [x, y, z] = [x, y, z].map(|v| (v >> shift & mask) as usize);
    let side = mask as usize + 1;
    palette.get((y * side + z) * side + x)
}

pub(super) fn biome_palette(
    b: &Tag,
    biomes: &Biomes,
    per_block: bool,
) -> Option<PalettedContainer> {
    let Tag::List(names) = b.get("palette")? else {
        return None;
    };
    let palette = names
        .iter()
        .map(|p| match p {
            Tag::String(s) => u32::from(biomes.saved_id(&s.to_string_lossy())),
            _ => 0,
        })
        .collect::<Vec<_>>();
    let data = match b.get("data") {
        Some(Tag::LongArray(data)) => Some(data.iter().map(|&w| w as u64).collect::<Vec<_>>()),
        _ => None,
    };
    biome_container(palette, data, per_block)
}

/// A section's biomes from its saved palette, as biome ids, and its words.
pub(super) fn biome_container(
    palette: Vec<u32>,
    data: Option<Vec<u64>>,
    per_block: bool,
) -> Option<PalettedContainer> {
    // Early Horizon 26.4 builds stamped quart palettes as 5136. Both layouts
    // use the same saved width, so only one can match a non-singleton's length.
    // Singletons ignore data and keep the version's layout.
    let quart = palette.len() > 1
        && data.as_ref().is_some_and(|words| {
            words.len() == storage_len(ceil_log2(palette.len()), BIOME_STRATEGY.entries())
        });
    let strategy = if per_block && !quart {
        BLOCK_BIOME_STRATEGY
    } else {
        BIOME_STRATEGY
    };
    PalettedContainer::from_packed_owned(strategy, palette, data).ok()
}

pub(super) fn decode_structure_refs(tag: &Tag, chunk: &mut Chunk) {
    if let Some(Tag::Compound(refs)) = tag.get("structures").and_then(|s| s.get("References")) {
        for (id, v) in refs {
            if let Tag::LongArray(starts) = v {
                let id: Arc<str> = Arc::from(id.to_string_lossy());
                for &p in starts {
                    chunk
                        .structure_refs
                        .push((id.clone(), (p as i32, (p >> 32) as i32)));
                }
            }
        }
    }
}

/// Decode the part [`encode_rest`] saves into a chunk whose sections are ready.
/// To decode saved ticks as well, restore their lists to `root` first.
pub fn decode_rest(
    root: &NamedTag,
    chunk: &mut Chunk,
    registry: &BlockRegistry,
    tables: Option<&SaveTables>,
) {
    let items = tables.and_then(SaveTables::saved_item_registry);
    decode_structure_refs(&root.tag, chunk);
    decode_after_sections(root, chunk, registry, tables, items);
}

pub(crate) fn retain_entity_metadata(
    extras: &mut ChunkExtras,
    names: &mut Vec<((i32, i32, i32), Tag)>,
    be: &((i32, i32, i32), crate::containers::BlockEntity),
    block_name: &str,
    entry: Tag,
) {
    let e = &entry;
    // A banner keeps its name in its model (`decode_banner`).
    let name = match &be.1 {
        crate::containers::BlockEntity::Banner(_) => None,
        crate::containers::BlockEntity::Sign(_) | crate::containers::BlockEntity::Mod(_) => {
            text(e.get("CustomName")).map(|name| string(&name))
        }
        _ => e.get("CustomName").and_then(nbt_component),
    };
    if let Some(name) = name {
        names.push((be.0, name));
    }
    let randomizable = randomizable_container(&be.1, block_name);
    if randomizable && let Some(pending) = PendingContainerLoot::from_tag(e) {
        extras.pending_loot.insert(be.0, pending);
    }
    let mut source = entry;
    strip_provenance(&mut source);
    if randomizable && let Tag::Compound(map) = &mut source {
        PendingContainerLoot::clear_tags(map);
    }
    extras.block_entity_sources.push((be.0, source));
}

pub(super) fn decode_after_sections(
    root: &NamedTag,
    chunk: &mut Chunk,
    registry: &BlockRegistry,
    tables: Option<&SaveTables>,
    items: Option<Arc<Registries>>,
) {
    let tag = &root.tag;
    let (x, z) = (chunk.x, chunk.z);
    let mut extras = ChunkExtras {
        last_update: number(tag.get("LastUpdate")).unwrap_or(0),
        ..ChunkExtras::default()
    };
    if let Some(Tag::List(entities)) = tag.get("block_entities") {
        let components = tables.and_then(|tables| tables.component_registry.as_deref());
        let item_tags = tables.and_then(|tables| {
            tables
                .component_item_tags
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        });
        let known_holder = |registry_id: &str, id: &str| {
            if registry_id != "minecraft:item" {
                return known_block_entity_holder(components, registry_id, id);
            }
            match id.strip_prefix('#') {
                Some(tag) => item_tags.as_ref().is_none_or(|tags| tags.contains(tag)),
                None => tables.is_none_or(|tables| {
                    tables.component_items.is_empty() || tables.component_items.contains(id)
                }),
            }
        };
        // Vanilla decodes a full chunk's block entities; a proto chunk's and a packed
        // one's are saved again as they were.
        let saved_items = items.filter(|_| {
            chunk_status(tag).is_none_or(|status| matches!(&*status, "minecraft:full" | "full"))
        });
        for source in entities {
            let mut entry = source.clone();
            let cleaned = saved_items.as_ref().is_some_and(|registry| {
                !crate::entity_nbt::flag(source, "keepPacked")
                    && drop_undecodable(&mut entry, registry)
            });
            if crate::block_entity_nbt::id(&entry).is_some_and(|id| id.starts_with("minecraft:")) {
                // Check registry ids here. Other codecs can require
                // dynamic world data beyond the chunk reader's tables.
                normalize_block_entity_component_map(
                    &mut entry,
                    components,
                    &known_holder,
                    |_, _| true,
                );
            }
            let e = &entry;
            if let Some(at) = block_entity_order::saved_at(e, [x, z]) {
                extras.block_entity_order.push(at);
            }
            let int = |k: &str| number(e.get(k)).map(|v| v as i32);
            let decoded = if let (Some(x), Some(y), Some(z)) = (int("x"), int("y"), int("z")) {
                let state = chunk.block(x & 15, y, z & 15);
                registry.state(state).and_then(|block| {
                    decode_block_entity_for_block(e, &block.name).map(|(_, be)| {
                        (
                            block_entity_pos((x, y, z), [chunk.x, chunk.z]),
                            be,
                            block.name.as_str(),
                        )
                    })
                })
            } else {
                None
            };
            match decoded {
                Some((pos, entity, block_name)) => {
                    let be = (pos, entity);
                    if horizon_core::provenance::in_disk_codec()
                        && text(e.get("id")).as_deref() == Some("minecraft:shulker_box")
                        && let Some(Tag::Long(raw)) =
                            e.get(horizon_core::provenance::STACK_ID_NBT_KEY)
                        && *raw != 0
                    {
                        extras.block_stack_ids.push((
                            be.0,
                            horizon_core::provenance::StackId::from_raw(*raw as u64),
                        ));
                    }
                    if let Ok(Some(data)) = attachment_compound(e.get(ATTACHMENTS_KEY)) {
                        extras.block_entity_attachments.push((
                            be.0,
                            horizon_mod_runtime::attachments::Attachments::from_nbt(data.clone()),
                        ));
                    }
                    retain_entity_metadata(
                        &mut extras,
                        &mut chunk.block_names,
                        &be,
                        block_name,
                        entry,
                    );
                    chunk.block_entities.push(be);
                }
                None => {
                    if cleaned {
                        entry = source.clone();
                    }
                    // Kept as saved, but a hidden stack ID stays only in a ledger-on save.
                    if !horizon_core::provenance::in_disk_codec() {
                        strip_provenance(&mut entry);
                    }
                    extras.block_entities.push(entry);
                }
            }
        }
    }
    // A pre-mod save has the vanilla states but no holder records at these positions.
    // Decode the ordinary saved entities first; only create the missing holders.
    use crate::block_entity_types::{WATER_CAULDRON, type_for};
    if let Some(kind) = type_for(WATER_CAULDRON) {
        let is_cauldron = |id| {
            registry
                .state(horizon_world::registry::BlockStateId(id))
                .is_some_and(|state| state.name == WATER_CAULDRON)
        };
        let layout = chunk.layout();
        for (sy, section) in chunk.sections.iter().enumerate() {
            if !section.blocks.maybe_has(is_cauldron) {
                continue;
            }
            let mut states = [0; 4096];
            section.unpack(&mut states);
            for (n, &state) in (0_i32..).zip(&states) {
                if !is_cauldron(state) {
                    continue;
                }
                let pos = (
                    chunk.x * 16 + (n & 15),
                    layout.min_y() + sy as i32 * 16 + (n >> 8),
                    chunk.z * 16 + ((n >> 4) & 15),
                );
                if !chunk.block_entities.iter().any(|(at, _)| *at == pos) {
                    use crate::containers::{BlockEntity, ModBlockEntity};
                    let entity = ModBlockEntity::new(kind.to_owned(), Default::default());
                    chunk
                        .block_entities
                        .push((pos, BlockEntity::Mod(Box::new(entity))));
                }
            }
        }
    }
    if let Tag::Compound(map) = tag {
        if let Ok(Some(data)) = attachment_compound(map.get(&ATTACHMENTS_KEY.into())) {
            extras.attachments =
                horizon_mod_runtime::attachments::Attachments::from_nbt(data.clone());
        }
        extras.root = map
            .iter()
            .filter(|(k, _)| !GENERATED_KEYS.contains(&k.to_string_lossy().as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
    }
    if let Some(t) = tables {
        extras.block_ticks = read_ticks(tag.get("block_ticks"), (x, z), |n| {
            t.block_ids.get(n).map(|&i| u32::from(i))
        });
        extras.fluid_ticks = read_ticks(tag.get("fluid_ticks"), (x, z), fluid_id);
    }
    chunk.saved = Some(Arc::new(extras));
}

/// The noise biomes in a chunk's record ([`SaveDir::saved_noise_biomes`]).
pub(crate) struct SavedNoiseBiomes {
    pub shape: LevelShape,
    /// One container per section of the level, from its floor up.
    pub sections: Vec<PalettedContainer>,
    /// The status the record is at.
    pub status: ChunkStatus,
    /// `ChunkAccess.isUpgrading`. Vanilla samples the biomes of any other chunk again when it
    /// has yet to reach `noise_biomes`, whatever it saved.
    pub upgrading: bool,
}
/// The `noise_biomes` of a record's sections, one container per section of the level from its own
/// floor up, as the generator and [`encode_proto`] count them. A column's sections
/// ([`LevelShape::column`]) can start lower.
pub(super) fn noise_biomes(
    tag: &Tag,
    biomes: &Biomes,
    shape: LevelShape,
) -> Option<Vec<PalettedContainer>> {
    let Some(Tag::List(sections)) = tag.get("sections") else {
        return None;
    };
    if !sections.iter().any(|s| s.get("noise_biomes").is_some()) {
        return None;
    }
    let mut values = vec![PalettedContainer::new(BIOME_STRATEGY, 0); shape.section_count()];
    for section in sections {
        if let Some(y) = number(section.get("Y"))
            && let Ok(si) = usize::try_from(y as i32 - shape.min_section())
            && let Some(value) = values.get_mut(si)
            && let Some(container) = section
                .get("noise_biomes")
                .and_then(|b| biome_palette(b, biomes, false))
        {
            *value = container;
        }
    }
    Some(values)
}
/// Whether a record's sections hold any block but air.
pub(super) fn holds_saved_blocks(
    tag: &Tag,
    registry: &BlockRegistry,
    layout: ColumnLayout,
) -> bool {
    let Some(Tag::List(sections)) = tag.get("sections") else {
        return false;
    };
    let air = registry.default_state("minecraft:air");
    sections.iter().any(|section| {
        number(section.get("Y"))
            .and_then(|y| layout.section_index(y as i32 * 16))
            .is_some()
            && matches!(
                section.get("block_states").and_then(|s| s.get("palette")),
                Some(Tag::List(palette)) if palette
                    .iter()
                    .any(|p| registry.saved_state_id(p).is_some_and(|id| Some(id) != air))
            )
    })
}
/// A proto chunk generation can resume: `terrain` (written to by a
/// neighbour's decoration) up to `spawn`. Earlier statuses hold nothing that
/// generating the chunk again doesn't reproduce, but for a chunk from before the world reached
/// below y 0: the upgrade leaves it its blocks under an earlier status, with a `retrogen`.
pub fn decode_proto(
    root: &NamedTag,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
) -> Option<SavedProto> {
    let layout = shape.column();
    let status = ChunkStatus::parse(&chunk_status(&root.tag)?).ok()?;
    let retrogen = root
        .tag
        .get("retrogen")
        .filter(|_| biome_upgrade(&root.tag).is_none())
        .map(BelowZeroRetrogen::from_nbt);
    let resumable = (ChunkStatus::Terrain..ChunkStatus::Full).contains(&status);
    let holds_blocks = match &retrogen {
        Some(Ok(data)) => data.target_status() >= ChunkStatus::Terrain,
        Some(Err(_)) => true,
        None => false,
    };
    if status >= ChunkStatus::Full || !(resumable || holds_blocks) {
        return None;
    }
    let mut column = decode_column(root, registry, biomes, tables, layout, None)?;
    column.block_entities.clear();
    let retrogen = match retrogen {
        Some(Ok(data)) => Some(data),
        // Unreadable upgrade data over saved blocks: upgrade them rather than lose them.
        Some(Err(error)) if !resumable => {
            if !holds_saved_blocks(&root.tag, registry, layout) {
                return None;
            }
            log::warn!(
                "Horizon: chunk {} {} keeps its blocks despite unreadable retrogen: {error}",
                column.x,
                column.z
            );
            BelowZeroRetrogen::new(ChunkStatus::Spawn, Vec::new()).ok()
        }
        _ => None,
    };
    let terrain_pending = status < ChunkStatus::Terrain
        && retrogen
            .as_ref()
            .is_some_and(|data| data.reruns(ChunkStatus::Terrain));
    let noise_biomes = noise_biomes(&root.tag, biomes, shape);
    let base = number(root.tag.get("yPos")).map_or(column.min_y(), |y| y as i32 * 16);
    if let Some(Tag::List(sections)) = root.tag.get("PostProcessing") {
        for (si, marks) in sections.iter().enumerate() {
            let Tag::List(marks) = marks else {
                continue;
            };
            for mark in marks {
                if let Tag::Short(p) = mark {
                    let p = i32::from(*p);
                    column.postprocess.push([
                        column.x * 16 + (p & 15),
                        base + si as i32 * 16 + ((p >> 4) & 15),
                        column.z * 16 + ((p >> 8) & 15),
                    ]);
                }
            }
        }
    }
    let list = |key: &str| match root.tag.get(key) {
        Some(Tag::List(list)) => list.clone(),
        _ => Vec::new(),
    };
    Some(SavedProto {
        column,
        // `RetroGen.getNextStatus` passes over the statuses it does not list: an old chunk
        // that already had its features does not get them twice.
        decorated: status >= ChunkStatus::Features
            || retrogen.as_ref().is_some_and(|data| {
                data.target_status() >= ChunkStatus::Features && !data.reruns(ChunkStatus::Features)
            }),
        block_entities: list("block_entities"),
        entities: list("entities"),
        noise_biomes,
        retrogen,
        terrain_pending,
        item_registry: tables.and_then(SaveTables::saved_item_registry),
    })
}

/// Read the stored `SkyLight`/`BlockLight` layers of a chunk saved with
/// `isLightOn` (`SerializableChunkData.read` + `ThreadedLevelLightEngine`),
/// so it needs no relighting. A missing sky layer repeats the bottom layer of
/// the section above it (15 above the highest stored one); a missing block
/// layer is dark.
pub fn load_light(tag: &Tag, chunk: &mut Chunk, sky_light: bool) {
    if tag.get("isLightOn") != Some(&Tag::Byte(1)) {
        return;
    }
    let Some(Tag::List(sections)) = tag.get("sections") else {
        return;
    };
    let mut layers: Vec<(Option<&[u8]>, Option<&[u8]>)> = vec![(None, None); chunk.sections.len()];
    // One pass over each section's entries instead of a `Tag::get` per key:
    // `get` rebuilds the key in a thread-local buffer and searches the
    // section's map, three times over for the same handful of entries. The
    // three keys have distinct lengths, so length picks the candidate and
    // the units only have to match that one key's bytes.
    let key_is = |units: &[u16], key: &str| {
        units.len() == key.len()
            && units
                .iter()
                .zip(key.bytes())
                .all(|(&unit, byte)| unit == u16::from(byte))
    };
    for section in sections {
        let Tag::Compound(entries) = section else {
            continue;
        };
        let (mut y, mut sky, mut block) = (None, None, None);
        for (key, value) in entries {
            match key.0.len() {
                1 if key_is(&key.0, "Y") => y = number(Some(value)),
                8 if key_is(&key.0, "SkyLight") => {
                    if let Tag::ByteArray(a) = value
                        && a.len() == 2048
                    {
                        sky = Some(&a[..]);
                    }
                }
                10 if key_is(&key.0, "BlockLight") => {
                    if let Tag::ByteArray(a) = value
                        && a.len() == 2048
                    {
                        block = Some(&a[..]);
                    }
                }
                _ => {}
            }
        }
        let Some(y) = y else {
            continue;
        };
        let Some(si) = chunk.section_index(y as i32 * 16) else {
            continue;
        };
        layers[si] = (sky, block);
    }
    light_sections(layers, chunk, sky_light);
}

/// [`load_light`] from the saved sky and block layers of each of the chunk's sections, 2048 bytes
/// each.
pub(super) fn light_sections(
    layers: Vec<(Option<&[u8]>, Option<&[u8]>)>,
    chunk: &mut Chunk,
    sky_light: bool,
) {
    // A saved layer is already the resident `Light::Sky`/`Light::Block`
    // layer: byte `i` holds block `2i` in its low nibble and `2i + 1` in its
    // high one. Both nibbles of each byte must match for a layer to be
    // uniform; only then is the whole section one value.
    let uniform_layer = |layer: &[u8]| {
        let first = layer[0];
        if first & 15 != first >> 4 {
            return None;
        }
        // Eight bytes at a time against the first byte repeated: a uniform
        // layer (the common case) scans 256 words instead of 2048 bytes.
        let pattern = u64::from_ne_bytes([first; 8]);
        let (words, _) = layer.as_chunks::<8>();
        words
            .iter()
            .all(|&w| u64::from_ne_bytes(w) == pattern)
            .then_some(first & 15)
    };
    let copy_layer = |layer: &[u8]| {
        crate::chunk::NibbleRows::from_layer(layer.try_into().expect("a 2048-byte layer"))
    };
    let mut above = [if sky_light { 15 } else { 0 }; 256];
    for (si, (sky, block)) in layers.into_iter().enumerate().rev() {
        let sky = sky.filter(|_| sky_light);
        let sky_uniform = sky.and_then(uniform_layer);
        let sky_varies = match sky {
            Some(_) => sky_uniform.is_none(),
            None => above.iter().any(|&v| v != above[0]),
        };
        let block_uniform = block.and_then(uniform_layer);
        let block_varies = block.is_some() && block_uniform.is_none();
        let sky_first = sky.map_or(above[0], |layer| layer[0] & 15);
        let block_first = block.map_or(0, |layer| layer[0] & 15);
        let section = Arc::make_mut(&mut chunk.sections[si]);
        section.compact();
        // The saved layer decides the resident variant directly: expand
        // only when both nibbles vary (which keeps `Light::Full`).
        section.light = match (sky_varies, block_varies) {
            (false, false) => Light::Uniform(sky_first << 4 | block_first),
            (false, true) => Light::Block(copy_layer(block.expect("block layer")), sky_first),
            (true, false) => {
                let layer = match sky {
                    Some(layer) => copy_layer(layer),
                    // No stored sky: the same 256-byte bottom row over and
                    // over, which is exactly `Light::packed`'s layer here.
                    None => {
                        let mut layer = [0u8; 2048];
                        for row in layer.as_chunks_mut::<128>().0 {
                            for (out, v) in
                                row.iter_mut().zip(above.as_chunks::<2>().0.iter().cycle())
                            {
                                *out = v[0] | v[1] << 4;
                            }
                        }
                        crate::chunk::NibbleRows::from_layer(&layer)
                    }
                };
                Light::Sky(layer, block_first)
            }
            (true, true) => {
                let mut data = Box::new([0u8; 4096]);
                match (sky, block) {
                    (Some(sky), Some(block)) => {
                        for ((pair, &s), &b) in
                            data.as_chunks_mut::<2>().0.iter_mut().zip(sky).zip(block)
                        {
                            pair[0] = s << 4 | (b & 15);
                            pair[1] = (s & 0xf0) | (b >> 4);
                        }
                    }
                    (None, Some(block)) => {
                        for (i, (pair, &b)) in data
                            .as_chunks_mut::<2>()
                            .0
                            .iter_mut()
                            .zip(block)
                            .enumerate()
                        {
                            pair[0] = above[(i * 2) & 255] << 4 | (b & 15);
                            pair[1] = above[(i * 2 + 1) & 255] << 4 | (b >> 4);
                        }
                    }
                    _ => unreachable!("both light kinds vary"),
                }
                Light::full(&data)
            }
        };
        if let Some(sky) = sky {
            for (pair, &s) in above.as_chunks_mut::<2>().0.iter_mut().zip(sky) {
                pair[0] = s & 15;
                pair[1] = s >> 4;
            }
        }
    }
    chunk.lit = true;
    chunk.light_loaded = true;
}

/// Decode a full saved column, including the light and legacy entities SaveDir loads.
pub fn decode_saved_full(root: &NamedTag, context: &BackendContext<'_>) -> Option<Chunk> {
    let items = context.tables.and_then(SaveTables::saved_item_registry);
    decode_saved_column(root, context, items)
}

pub(super) fn decode_saved_column(
    root: &NamedTag,
    context: &BackendContext<'_>,
    items: Option<Arc<Registries>>,
) -> Option<Chunk> {
    let mut chunk = decode_full(
        root,
        context.registry,
        context.biomes,
        context.tables,
        context.shape.column(),
        items,
    )?;
    load_light(&root.tag, &mut chunk, context.shape.sky_light);
    chunk.entities = horizon_world::chunk::legacy_entities(&root.tag);
    Some(chunk)
}
