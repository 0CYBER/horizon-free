use super::*;

/// Loads saved chunks before falling back to generation.
pub struct Persistent<G> {
    pub inner: Arc<G>,
    pub save: Arc<SaveDir>,
    pub registry: Arc<crate::assets::Assets>,
    pub biomes: Arc<Biomes>,
}

/// Unpack a section's paletted container into `out` (4096 blocks or 64 biome
/// cells): each entry's palette index as stored, unchecked. Returns the
/// palette's length, `None` for a container vanilla does not write. Once a
/// section: far terrain looked both up by name for each block (#6386).
pub(super) fn lod_palette_indices(
    container: &Tag,
    out: &mut [u16],
    minimum_bits: u32,
) -> Option<usize> {
    let palette = match container.get("palette")? {
        Tag::List(palette) if (1..=out.len()).contains(&palette.len()) => palette,
        _ => return None,
    };
    if palette.len() == 1 {
        out.fill(0);
        return Some(1);
    }
    let bits = (usize::BITS - (palette.len() - 1).leading_zeros()).max(minimum_bits) as usize;
    let per_word = 64 / bits;
    let Tag::LongArray(data) = container.get("data")? else {
        return None;
    };
    if data.len() != out.len().div_ceil(per_word) {
        return None;
    }
    for (word, indices) in data.iter().zip(out.chunks_mut(per_word)) {
        let mut word = *word as u64;
        for index in indices {
            *index = (word & ((1 << bits) - 1)) as u16;
            word >>= bits;
        }
    }
    Some(palette.len())
}
pub(super) fn lod_light_layers(
    sections: &[(i32, &Tag)],
    layout: ColumnLayout,
    sky_light: bool,
) -> Box<[u8]> {
    let mut layers = vec![(None, None); layout.sections()];
    for &(y, section) in sections {
        let layer = |name: &str| match section.get(name) {
            Some(Tag::ByteArray(data)) if data.len() == 2048 => Some(&data[..]),
            _ => None,
        };
        layers[(y - (layout.min_y() >> 4)) as usize] = (
            if sky_light { layer("SkyLight") } else { None },
            layer("BlockLight"),
        );
    }
    let mut light = vec![0u8; layout.sections() * 4096].into_boxed_slice();
    let mut above = [if sky_light { 15u8 } else { 0 }; 256];
    let nibble = |data: &[u8], index: usize| (data[index / 2] >> ((index & 1) * 4)) & 15;
    for si in (0..layout.sections()).rev() {
        let (sky, block) = layers[si];
        let section = &mut light[si * 4096..(si + 1) * 4096];
        for (index, value) in section.iter_mut().enumerate() {
            *value = sky.map_or(above[index & 255], |data| nibble(data, index)) << 4
                | block.map_or(0, |data| nibble(data, index));
        }
        // Missing sky layers inherit the bottom layer above, as load_light does.
        for (index, value) in above.iter_mut().enumerate() {
            *value = section[index] >> 4;
        }
    }
    light
}
pub(super) fn lod_face_light(light: &[u8], x: usize, y: usize, z: usize) -> u16 {
    let index = y * 256 + z * 16 + x;
    let mut sky = light[index] >> 4;
    let mut block = light[index] & 15;
    for (valid, index) in [
        (x > 0, index.wrapping_sub(1)),
        (x < 15, index + 1),
        (z > 0, index.wrapping_sub(16)),
        (z < 15, index + 16),
        (y > 0, index.wrapping_sub(256)),
        (index + 256 < light.len(), index + 256),
    ] {
        if valid {
            sky = sky.max(light[index] >> 4);
            block = block.max(light[index] & 15);
        }
    }
    u16::from(sky) << 4 | u16::from(block) << 12
}
pub(super) fn classify_lod_state(
    state: BlockStateId,
    name: &str,
    properties: &crate::assets::Properties,
    water_state: Option<BlockStateId>,
) -> (BlockStateId, bool, bool) {
    let facts = properties.heightmap_state(state);
    let fluid = matches!(name, "minecraft:water" | "minecraft:lava");
    // Chorus is thin and non-solid but still far-End detail.
    let chorus = matches!(name, "minecraft:chorus_plant" | "minecraft:chorus_flower");
    let solid = facts.blocks_motion_in_heightmap();
    // Kelp and seagrass: the water they hold. Left out, the
    // water stopped short where they reach the surface.
    match water_state {
        Some(water) if !fluid && !solid && facts.has_fluid() => (water, true, true),
        _ => (state, fluid, fluid || solid || chorus),
    }
}
pub(super) fn decode_lod_surfaces(
    root: &NamedTag,
    assets: &crate::assets::Assets,
    biomes: &Biomes,
    layout: ColumnLayout,
    sky_light: bool,
) -> Option<LodSurfaces> {
    decode_lod_surfaces_with(
        root,
        &assets.registry,
        &assets.properties,
        biomes,
        layout,
        sky_light,
    )
}
pub(super) fn decode_lod_surfaces_with(
    root: &NamedTag,
    registry: &BlockRegistry,
    properties: &crate::assets::Properties,
    biomes: &Biomes,
    layout: ColumnLayout,
    sky_light: bool,
) -> Option<LodSurfaces> {
    let Tag::List(sections) = root.tag.get("sections")? else {
        return None;
    };
    let water_state = registry.default_state("minecraft:water");
    let mut sections: Vec<_> = sections
        .iter()
        .filter_map(|section| {
            let y = number(section.get("Y"))? as i32;
            layout
                .section_index(y * 16)
                .is_some()
                .then_some((y, section))
        })
        .collect();
    sections.sort_unstable_by_key(|(y, _)| std::cmp::Reverse(*y));
    let mut columns: Box<[crate::lod::Column; 256]> =
        Box::new(std::array::from_fn(|_| crate::lod::Column {
            surface: None,
            spans: crate::lod::Spans::new(),
        }));
    let mut water = [None; 256];
    // The height of each column's snow layer, if it has one over its top block.
    let mut snow = [None; 256];
    let light = lod_light_layers(&sections, layout, sky_light);
    let mut states = BTreeMap::new();
    let mut indices = [0u16; 4096];
    for (section_y, section) in sections {
        if let Some(blocks) = section.get("block_states") {
            let Tag::List(palette) = blocks.get("palette")? else {
                return None;
            };
            let mut layers = Vec::with_capacity(palette.len());
            // Resolve each state once per palette, rather than parsing NBT for every block.
            let palette: Vec<_> = palette
                .iter()
                .map(|entry| {
                    let mut descriptor = BlockState::from_nbt(entry).ok()?;
                    let replaced = (registry.default_state(&descriptor.name).is_none())
                        .then(|| horizon_world::replaced_ids::block(&descriptor.name))
                        .flatten();
                    // As the chunk reads it: the property values both blocks have.
                    if let Some(name) = replaced {
                        descriptor.name = name;
                        let state = registry.tolerant_state_id_from_nbt(entry);
                        layers.push(descriptor.name == "minecraft:snow");
                        return Some(state.map(|state| {
                            classify_lod_state(state, &descriptor.name, properties, water_state)
                        }));
                    }
                    layers.push(descriptor.name == "minecraft:snow");
                    let state = *states.entry(descriptor.clone()).or_insert_with(|| {
                        registry
                            .id(&descriptor)
                            .or_else(|| registry.default_state(&descriptor.name))
                    });
                    Some(state.map(|state| {
                        classify_lod_state(state, &descriptor.name, properties, water_state)
                    }))
                })
                .collect::<Option<_>>()?;
            let length = lod_palette_indices(blocks, &mut indices, 4)?;
            if indices.iter().any(|&index| usize::from(index) >= length) {
                return None;
            }
            if layers.contains(&true) {
                for (index, &block) in indices.iter().enumerate().rev() {
                    if layers[usize::from(block)] {
                        snow[index % 256].get_or_insert(section_y * 16 + (index / 256) as i32);
                    }
                }
            }
            // The air above the ground, mostly: nothing here is far terrain.
            if !palette.iter().flatten().any(|&(_, _, kept)| kept) {
                continue;
            }
            let mut values = [0u16; 4096];
            let mut per_block = false;
            if let Some(container) = section
                .get("biomes")
                .or_else(|| section.get("noise_biomes"))
                && let Some(Tag::List(names)) = container.get("palette")
            {
                per_block = lod_palette_indices(container, &mut values, 1).is_some();
                let cell_biomes = if per_block {
                    &mut values[..]
                } else {
                    lod_palette_indices(container, &mut values[..64], 1)?;
                    &mut values[..64]
                };
                let ids: Vec<u16> = names
                    .iter()
                    .map(|entry| match entry {
                        Tag::String(name) => biomes.id(&name.to_string_lossy()),
                        _ => 0,
                    })
                    .collect();
                for biome in cell_biomes {
                    *biome = ids.get(usize::from(*biome)).copied().unwrap_or(0);
                }
            }
            for z in 0..16 {
                for x in 0..16 {
                    let cell = z * 16 + x;
                    let column = &mut columns[cell];
                    for y in (0..16).rev() {
                        let Some((state, fluid, true)) =
                            palette[usize::from(indices[y * 256 + cell])]
                        else {
                            continue;
                        };
                        let biome = values[if per_block {
                            y * 256 + cell
                        } else {
                            (y / 4) * 16 + (z / 4) * 4 + x / 4
                        }];
                        let height = section_y * 16 + y as i32 + 1;
                        if column.surface.is_none() {
                            if fluid {
                                water[cell].get_or_insert((height, state));
                            } else {
                                column.surface = Some(crate::lod::Surface {
                                    height,
                                    state,
                                    water: water[cell],
                                    biome,
                                });
                            }
                        }
                        let light =
                            lod_face_light(&light, x, (height - 1 - layout.min_y()) as usize, z);
                        let min = (height - 1) as i16;
                        let max = height as i16;
                        if let Some(previous) = column.spans.last_mut()
                            && previous.min == max
                            && (previous.state, previous.biome, previous.light)
                                == (state, biome, light)
                        {
                            previous.min = min;
                        } else {
                            column.spans.push(crate::lod::Span {
                                min,
                                max,
                                state,
                                biome,
                                light,
                            });
                        }
                    }
                }
            }
        }
    }
    // Spans are pushed top down, so the reverse puts the topmost last, as
    // `Column::from_chunk` leaves them. Water keeps the chunk's own light,
    // a level less per block, as the generator's far columns shade it.
    for (column, snow) in columns.iter_mut().zip(snow) {
        column.spans.reverse();
        column.mark_snow(|y| snow == Some(y));
    }
    Some(Arc::from(columns))
}

impl SaveDir {
    /// What the generator takes from the world beyond the dimension's folder: the world's seed and
    /// generation settings, as a short digest (empty for a world that has none).
    pub(super) fn world_generation(&self) -> String {
        use sha2::Digest;
        // The world is the parent of this folder's `dimensions/` (as in `DatafixContext::of`):
        // a dimension id with a path (`moon:system/planet`) puts the folder deeper than three
        // ancestors below the world.
        self.root
            .ancestors()
            .find(|at| at.file_name().is_some_and(|name| name == "dimensions"))
            .and_then(|dimensions| dimensions.parent())
            .and_then(world_gen_settings)
            .map_or_else(String::new, |settings| {
                sha2::Sha256::digest(format!("{settings:?}"))
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect()
            })
    }
}

impl<G: ChunkGenerator> ChunkGenerator for Persistent<G> {
    type Worker = G::Worker;
    fn worker(&self) -> G::Worker {
        let save = self.save.clone();
        self.inner
            .set_saved_starts(Arc::new(move |pos| save.saved_starts(pos.x, pos.z)));
        self.inner.worker()
    }
    fn lod_sampler(self: Arc<Self>) -> Box<dyn crate::streaming::LodSampler> {
        let inner = ChunkGenerator::lod_sampler(self.inner.clone());
        let generated = Arc::new(crate::lod::cache::DiskCache::new(
            self.save.root.join("data/horizon_far_terrain"),
            crate::lod::cache::build_key(self.registry.registry.len(), self.biomes.list.len()),
        ));
        let bake = crate::lod::bake::LodBake::open(
            &self.save.root,
            self.save.shape,
            self.registry.registry.len(),
            self.biomes.list.len(),
            || self.save.world_generation(),
            crate::lod_net::caches().disk,
        );
        self.save.keep_far_summaries(&self.registry, &self.biomes);
        Box::new(SavedLodSampler {
            stop: Arc::default(),
            seen: self.save.far_changes().end(),
            generator: self,
            inner,
            cache: Default::default(),
            details: Vec::new(),
            approximate: false,
            max_saved_stride: far_lod::SAVED_LOD_STRIDE,
            generated,
            bake,
        })
    }
    fn load(&self, x: i32, z: i32) -> Option<Chunk> {
        self.load_again(x, z).0
    }
    fn load_again(&self, x: i32, z: i32) -> (Option<Chunk>, bool) {
        self.save
            .tables
            .get_or_init(|| Arc::new(SaveTables::new(&self.registry)));
        let read = (self.save).try_load(x, z, &self.registry.registry, &self.biomes);
        let unread = matches!(&read, Err(Unread { whole: true })) && self.save.backend.is_none();
        let Some(mut chunk) = read.ok().flatten() else {
            return (None, unread);
        };
        for s in &mut chunk.sections {
            Arc::make_mut(s).compact();
        }
        // Columns with saved light skip the lighting pass that normally shares
        // uniform sections. Do this after compaction so it won't copy them again.
        if chunk.light_loaded {
            crate::chunk::share_uniform(&mut chunk.sections);
        }
        self.save.read_chunk_entities(&mut chunk);
        (Some(chunk), false)
    }
    fn read_entities(&self, chunk: &mut Chunk) {
        self.save.read_chunk_entities(chunk);
    }
    fn accept_entities(&self, chunk: &mut Chunk) {
        use crate::chunk::EntityRead;
        if chunk.entity_read != EntityRead::Ready {
            // A deletion or replacement can land while this result waits for
            // admission. This rare retry is deliberately synchronous. Append
            // to any generated or legacy inline trees the terrain already had.
            let (x, z) = (chunk.x, chunk.z);
            match self
                .save
                .load_entities_from(x, z, None, |data| self.save.read_entity_data(x, z, data))
            {
                Ok((trees, data)) => {
                    chunk.set_entity_data(data);
                    chunk.entities.extend(trees);
                    chunk.entity_read = EntityRead::Ready;
                }
                Err(_) => chunk.entity_read = EntityRead::Unreadable,
            }
        }
    }
    fn lod_surface(&self, worker: &mut G::Worker, x: i32, z: i32) -> Option<crate::lod::Surface> {
        // Resident/visited summaries override this procedural fallback in the LOD cache.
        self.inner.lod_surface(worker, x, z)
    }
    fn prepare_loaded(&self, worker: &mut G::Worker, chunk: &Chunk) {
        self.inner.prepare_loaded(worker, chunk);
    }
    fn forget_kept_starts(&self) {
        self.inner.forget_kept_starts();
    }
    fn forget_starts_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.inner.forget_starts_of(which);
    }
    fn forget_samples_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.inner.forget_samples_of(which);
        self.save.close_unused_regions(which);
    }
    fn all_idle(&self) {
        self.inner.all_idle();
    }
    fn idle(&self, worker: &mut G::Worker) {
        self.inner.idle(worker);
    }
    fn proto(&self, worker: &mut G::Worker, x: i32, z: i32) -> crate::streaming::Proto {
        let read = (self.save).try_load_proto(x, z, &self.registry.registry, &self.biomes);
        // Of this attempt, not of the position: another read, before or in another streamer, says
        // nothing about it.
        let stand_in = matches!(&read, Err(Unread { whole: true })) && self.save.backend.is_none();
        let saved = read.ok().flatten();
        // A saved proto chunk resumes where it was saved, as vanilla's does.
        // A record from another slot (a copied region file) is laid over this slot's own terrain.
        let mut proto = saved
            .as_ref()
            .filter(|saved| (saved.column.x, saved.column.z) == (x, z))
            .and_then(|saved| self.inner.resume_proto(worker, saved))
            .unwrap_or_else(|| self.inner.proto(worker, x, z));
        if let Some(saved) = saved {
            self.inner.restore_proto(&mut proto, saved);
        }
        if stand_in {
            self.inner.mark_stand_in(&mut proto);
        }
        proto
    }
    /// The inner generator's rule: streaming asks the wrapper, so a saved
    /// world must not turn a failed proto chunk into a column either.
    fn generated(&self, proto: &crate::streaming::Proto) -> bool {
        self.inner.generated(proto)
    }
    fn is_decorated(&self, proto: &crate::streaming::Proto) -> bool {
        self.inner.is_decorated(proto)
    }
    fn proto_status(
        &self,
        proto: &crate::streaming::Proto,
    ) -> Option<horizon_world::chunk_status::ChunkStatus> {
        self.inner.proto_status(proto)
    }
    fn proto_block(&self, proto: &crate::streaming::Proto, pos: [i32; 3]) -> Option<u32> {
        self.inner.proto_block(proto, pos)
    }
    fn light_view(&self, proto: &crate::streaming::Proto) -> Option<Chunk> {
        self.inner.light_view(proto)
    }
    fn non_air_sections(
        &self,
        proto: &crate::streaming::Proto,
    ) -> Option<crate::section_mask::SectionMask> {
        self.inner.non_air_sections(proto)
    }
    fn cache_census(&self) -> Vec<(&'static str, usize, Option<usize>)> {
        self.inner.cache_census()
    }
    fn proto_heap_bytes(&self, proto: &crate::streaming::Proto) -> ([usize; 6], [usize; 16]) {
        self.inner.proto_heap_bytes(proto)
    }
    fn save_protos(&self, protos: &[&crate::streaming::Proto]) {
        self.save
            .tables
            .get_or_init(|| Arc::new(SaveTables::new(&self.registry)));
        let saved: Vec<SavedProto> = protos
            .iter()
            .filter_map(|p| self.inner.saved_proto(p))
            .collect();
        if let Err(e) = self
            .save
            .save_protos(saved, &self.registry.registry, &self.biomes)
            && !e.is::<StorageFailed>()
        {
            log::warn!("Horizon: failed to save proto chunks: {e}");
        }
    }
    fn save_finished(&self, mut chunk: Chunk) {
        self.save
            .tables
            .get_or_init(|| Arc::new(SaveTables::new(&self.registry)));
        let key = (chunk.x, chunk.z);
        // Nobody was in it, so nothing of a stand-in is worth keeping: the entities saved beside
        // the record that did not read stay as they are too.
        if chunk.stand_in {
            self.save.report_held_back(key.0, key.1);
            return;
        }
        ChunkGenerator::accept_entities(self, &mut chunk);
        let trees = std::mem::take(&mut chunk.entities);
        let snapshot = EntitySnapshot {
            live: chunk.take_entity_data(),
            ..Default::default()
        };
        let entities =
            (chunk.entity_read != crate::chunk::EntityRead::Unreadable).then_some((key, trees));
        let saved = self
            .save
            .save_later(&[Arc::new(chunk)], &self.registry.registry, &self.biomes)
            .and_then(|_| {
                self.save.save_entity_snapshot(
                    entities.into_iter().collect(),
                    HashMap::new(),
                    false,
                    None,
                    None,
                    &snapshot,
                )
            });
        if let Err(e) = saved
            && !e.is::<StorageFailed>()
        {
            log::warn!("Horizon: failed to save chunk {} {}: {e}", key.0, key.1);
        }
    }
    fn decorates(&self) -> bool {
        self.inner.decorates()
    }
    fn decorates_beside_final(&self) -> bool {
        self.inner.decorates_beside_final()
    }
    fn proto_beside_final(
        &self,
        worker: &mut G::Worker,
        snapshot: &Chunk,
    ) -> Option<crate::streaming::Proto> {
        self.inner.proto_beside_final(worker, snapshot)
    }
    fn final_writes(
        &self,
        snapshot: &Chunk,
        proto: &crate::streaming::Proto,
    ) -> Vec<([i32; 3], u32)> {
        self.inner.final_writes(snapshot, proto)
    }
    fn final_block_entities(
        &self,
        entries: &[(&crate::streaming::Proto, &[([i32; 3], u32)])],
    ) -> Vec<((i32, i32, i32), crate::chunk::block_entity::BlockEntity)> {
        self.inner.final_block_entities(entries)
    }
    fn decorate(&self, worker: &mut G::Worker, region: &mut [crate::streaming::Proto; 9]) {
        self.inner.decorate(worker, region);
    }
    fn mark_stand_in(&self, proto: &mut crate::streaming::Proto) {
        self.inner.mark_stand_in(proto);
    }
    fn finish(&self, proto: crate::streaming::Proto) -> Chunk {
        self.inner.finish(proto)
    }
}

/// `IOWorker.isOldChunk`: saved before DataVersion 5122, or with `blending_data`.
pub(super) fn record_is_old(root: &NamedTag) -> bool {
    let before_blending = match root.tag.get("DataVersion") {
        Some(Tag::Int(version)) => *version < 5122,
        _ => true,
    };
    before_blending || matches!(root.tag.get("blending_data"), Some(Tag::Compound(_)))
}
