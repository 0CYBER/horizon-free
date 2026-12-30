//! Generated chunk state and block-heightmap metadata, moved out of `generator.rs` unchanged.
use super::*;

impl HeightmapState for GenBlockState {
    fn is_air(self) -> bool {
        self.air
    }
    fn is_air_block(self) -> bool {
        self.air_block
    }
    fn has_fluid(self) -> bool {
        self.fluid
    }
    fn blocks_motion_in_heightmap(self) -> bool {
        self.motion
    }
    fn blocks_motion_in_heightmap_no_leaves(self) -> bool {
        self.no_leaves
    }
}
impl GenBlockStates {
    pub fn get(&self, id: BlockStateId) -> GenBlockState {
        self.0.get(id.0 as usize).copied().unwrap_or_default()
    }
}
impl TerrainBlockStates for GenBlockStates {
    type State = GenBlockState;
    fn heightmap_state(&self, id: BlockStateId) -> GenBlockState {
        self.get(id)
    }
}

impl ProtoChunk {
    /// Its own heap bytes by part (`horizon-ctl memory`): packed blocks,
    /// section palettes and lists, heightmaps, other terrain data, biomes,
    /// and the box with its structure lists (the starts it shares not counted).
    pub fn heap_bytes(&self) -> [usize; 6] {
        let [storage, lists, heightmaps, other] = self.terrain.heap_bytes();
        [
            storage,
            lists,
            heightmaps,
            other,
            self.biomes.heap_bytes() + self.baked_biomes.heap_bytes(),
            std::mem::size_of::<Self>()
                + self.block_entities.capacity()
                    * std::mem::size_of::<([i32; 3], horizon_core::nbt::Compound)>()
                + self.structure_starts.capacity() * std::mem::size_of::<usize>()
                + self.entities.capacity() * std::mem::size_of::<horizon_core::nbt::Compound>(),
        ]
    }
    /// A copy of a chunk fresh from [`GeneratorWorker::generate_proto`] for another decoration
    /// region of its level, without its structure starts: a start remembers what placing it did,
    /// so each region takes its own ([`GeneratorWorker::renew_structure_starts`]).
    pub fn copy_without_starts(&self) -> Self {
        Self {
            terrain: self.terrain.copy(),
            biomes: self.biomes.clone(),
            baked_biomes: self.baked_biomes.clone(),
            biomes_replaced: self.biomes_replaced,
            data: self.data.clone(),
            decorated: self.decorated,
            block_entities: self.block_entities.clone(),
            structure_starts: Vec::new(),
            own_starts: Starts::default(),
            across_references: Vec::new(),
            entities: self.entities.clone(),
            saved_root: self.saved_root.clone(),
            full: self.full,
        }
    }
    pub fn position(&self) -> ChunkPos {
        self.terrain.position()
    }
    pub fn block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        self.terrain.block(x, y, z)
    }
    /// Move this chunk `[dx, dz]` chunks with everything it holds at absolute positions (ticks,
    /// block entity data, entities): a stored chunk stands in for an alias of itself while a
    /// region across an aliased edge decorates, then moves back.
    pub fn shift_chunks(&mut self, [dx, dz]: [i32; 2]) {
        if dx == 0 && dz == 0 {
            return;
        }
        self.terrain.shift_chunks([dx, dz]);
        Arc::make_mut(&mut self.biomes).shift_chunks([dx, dz]);
        let (bx, bz) = (dx * 16, dz * 16);
        for (pos, _) in &mut self.block_entities {
            pos[0] += bx;
            pos[2] += bz;
        }
        for entity in &mut self.entities {
            if let Some(horizon_core::nbt::Tag::List(pos)) = entity.get_mut(&"Pos".into()) {
                for (i, by) in [(0, bx), (2, bz)] {
                    if let Some(horizon_core::nbt::Tag::Double(bits)) = pos.get_mut(i) {
                        *bits = (f64::from_bits(*bits) + f64::from(by)).to_bits();
                    }
                }
            }
            // A hanging entity's attachment moves with it (`block_pos`, or the old `TileX`/`TileZ`).
            if let Some(horizon_core::nbt::Tag::IntArray(at)) = entity.get_mut(&"block_pos".into())
                && at.len() == 3
            {
                at[0] += bx;
                at[2] += bz;
            }
            for (key, by) in [("TileX", bx), ("TileZ", bz)] {
                if let Some(horizon_core::nbt::Tag::Int(at)) = entity.get_mut(&key.into()) {
                    *at += by;
                }
            }
        }
    }
    /// Lay `shaper`'s runs over this chunk (`chunk_shaper::chunk_shaper_for`), as its last
    /// generation step: each block of a run is set to its block's default state, the parts
    /// outside the chunk or its height are left out, and a block the registry doesn't know is
    /// skipped. The block entity data of a block a run covers goes, even where a later run
    /// puts the same block back.
    pub fn shape(&mut self, shaper: &dyn horizon_core::chunk_shape::ChunkShaper) {
        let pos = self.position();
        let data = Arc::clone(&self.data);
        let (x0, z0) = (pos.x * 16, pos.z * 16);
        let (min_y, max_y) = (
            self.terrain.min_y(),
            self.terrain.min_y() + self.terrain.height(),
        );
        // The block entity data positions a run covers.
        let mut covered = vec![false; self.block_entities.len()];
        let entities = &self.block_entities;
        let terrain = &mut self.terrain;
        shaper.shape(pos.x, pos.z, &mut |run| {
            if !(x0..x0 + 16).contains(&run.x) || !(z0..z0 + 16).contains(&run.z) {
                return;
            }
            let Some(state) = data.registry.default_state(run.block) else {
                return;
            };
            let top = (i64::from(run.y) + i64::from(run.height)).min(i64::from(max_y)) as i32;
            let bottom = run.y.max(min_y);
            for y in bottom..top {
                let _ = terrain.set_block_worldgen(run.x, y, run.z, state);
            }
            for (covered, (p, _)) in covered.iter_mut().zip(entities) {
                *covered |= p[0] == run.x && p[2] == run.z && (bottom..top).contains(&p[1]);
            }
        });
        let mut covered = covered.into_iter();
        self.block_entities
            .retain(|_| !covered.next().unwrap_or(false));
    }
    pub fn block_name(&self, x: i32, y: i32, z: i32) -> &str {
        &self
            .data
            .registry
            .state(self.block(x, y, z))
            .expect("registered state")
            .name
    }
    /// Stored quart biome (4×4×4 cell) containing this block, without the
    /// client's biome zoom. X/Z wrap to this chunk; Y clamps to its range.
    pub fn biome_id_at(&self, x: i32, y: i32, z: i32) -> BiomeId {
        *self.biomes.noise_biome([x >> 2, y >> 2, z >> 2])
    }
    pub fn biome_at(&self, x: i32, y: i32, z: i32) -> &str {
        self.data.biome_name(self.biome_id_at(x, y, z))
    }
    pub fn biomes(&self) -> &BiomeChunk<BiomeId> {
        &self.biomes
    }
    pub(in super::super) fn biome_snapshot(&self) -> Arc<BiomeChunk<BiomeId>> {
        Arc::clone(&self.biomes)
    }
    pub fn noise_biome_sections(&self) -> impl Iterator<Item = &[BiomeId; 64]> {
        (0..).map_while(|index| self.biomes.section(index))
    }
    pub fn replace_noise_biomes(&mut self, sections: Vec<[BiomeId; 64]>) {
        let mut replacement = BiomeChunk::new(
            self.position(),
            self.biomes.quart_range().0 * 4,
            self.terrain.height(),
            BiomeId(0),
        )
        .expect("existing biome bounds");
        for (index, values) in sections.into_iter().enumerate() {
            replacement.set_section(index, values);
        }
        self.biomes = Arc::new(replacement);
        self.biomes_replaced = true;
    }
    pub fn baked_biomes(&self) -> &BlockBiomeChunk<BiomeId> {
        &self.baked_biomes
    }
    /// [`Self::baked_biomes`], unless the quart biomes were replaced since or this chunk stands
    /// in for an alias of itself: the zoom's answers belong to the place they were baked at.
    pub(in super::super) fn current_block_biomes(&self) -> Option<Arc<BlockBiomeChunk<BiomeId>>> {
        (!self.biomes_replaced && self.baked_biomes.position() == self.biomes.position())
            .then(|| self.baked_biomes.clone())
    }
    pub fn data(&self) -> &Arc<GeneratorData> {
        &self.data
    }
    /// Structure starts referencing this chunk: (structure id, start chunk,
    /// inclusive bounding box min/max).
    pub fn structures(&self) -> Vec<(&str, ChunkPos, [i32; 3], [i32; 3])> {
        self.structure_starts
            .iter()
            .chain(&self.across_references)
            .map(|s| {
                (
                    s.name.as_str(),
                    s.chunk,
                    s.bounding_box.min,
                    s.bounding_box.max,
                )
            })
            .collect()
    }
    pub fn is_decorated(&self) -> bool {
        self.decorated
    }
    /// The structure starts this chunk holds itself (`structures.starts`).
    pub fn own_starts(&self) -> Vec<Arc<super::super::structure::start::StructureStart>> {
        self.own_starts.to_vec()
    }
    /// Also restores a saved proto chunk that was decorated before it was saved.
    pub fn set_decorated(&mut self) {
        self.decorated = true;
    }
    /// Undoes [`Self::set_decorated`] after a structures-only pass, so the full decoration still
    /// runs (the pass for the starts across an aliased edge).
    pub fn clear_decorated(&mut self) {
        self.decorated = false;
    }
    /// Keeps a reference to each of `starts`, which reach this chunk from across an aliased
    /// edge. Decoration and terrain don't read these: the structures-only pass places them.
    pub fn add_across_references(
        &mut self,
        starts: Vec<Arc<super::super::structure::start::StructureStart>>,
    ) {
        for start in starts {
            let known = self.structure_starts.iter().chain(&self.across_references);
            if !known
                .into_iter()
                .any(|s| s.name == start.name && s.chunk == start.chunk)
            {
                self.across_references.push(start);
            }
        }
    }
    /// Puts `starts` in place of the starts referencing this chunk, returning the old ones.
    pub fn replace_structure_starts(
        &mut self,
        starts: Vec<Arc<super::super::structure::start::StructureStart>>,
    ) -> Vec<Arc<super::super::structure::start::StructureStart>> {
        std::mem::replace(&mut self.structure_starts, starts)
    }
    /// Whether this stands for a full chunk in a decoration region ([`Self::set_full`]).
    pub fn is_full(&self) -> bool {
        self.full
    }
    /// Marks this as a full chunk standing in a decoration region (`ImposterProtoChunk`
    /// with `allowWrites` false): ordinary feature writes leave it as it is.
    pub fn set_full(&mut self) {
        self.full = true;
    }
    /// Highest non-air block + 1 in the column (WORLD_SURFACE).
    pub fn surface_height(&self, x: i32, z: i32) -> i32 {
        self.terrain
            .heightmap(HeightmapType::WorldSurface)
            .and_then(|map| map.first_available(x & 15, z & 15).ok())
            .unwrap_or(self.terrain.min_y())
    }
}
