//! Biome and height queries for structure generation on one worker.
use super::*;

/// Biome and height queries for structure generation on one worker.
pub(in super::super) struct StructureQueries<'a, R: RandomSource> {
    pub(super) pipeline: &'a Pipeline<R>,
    pub(super) worker: &'a mut WorkerState,
    pub(super) valid: BTreeSet<BiomeId>,
}
impl<R: RandomSource> super::super::structure::jigsaw::JigsawContext for StructureQueries<'_, R>
where
    R::Positional: Clone + Send + Sync,
{
    fn density(&mut self, function: &str, pos: [i32; 3]) -> Option<f64> {
        let sampler = self.pipeline.corner_densities.get(function)?;
        // `SamplerContext.EMPTY_UNCACHED`.
        let value = sampler.sample_value(&mut SamplerContext::default(), pos);
        Some(f64::from(value.ok()?))
    }
    // Structure.GenerationContext.heightAccessor: the chunk, so the level's range.
    fn min_y(&self) -> i32 {
        self.pipeline.settings.level_min_y
    }
    fn max_y(&self) -> i32 {
        self.pipeline.settings.level_min_y + self.pipeline.settings.level_height - 1
    }
    fn base_height(&mut self, x: i32, z: i32, kind: HeightmapType) -> i32 {
        if let Some(h) = self.worker.heights.get(&(x, z, kind as u8)) {
            return *h;
        }
        let h = self.pipeline.base_height(self.worker, x, z, kind);
        if self.worker.heights.len() > 65536 {
            self.worker.heights.clear();
        }
        self.worker.heights.insert((x, z, kind as u8), h);
        h
    }
    /// JigsawPlacement.couldStructureExistInColumn: one resolver for the
    /// column (createResolverForChunk, a bulk climate volume of 1 x n x 1
    /// quarts, as the biome stage samples a chunk), then each quart from the
    /// bottom. One volume costs about what a few single climate samples do;
    /// a column without a valid biome took one sample per quart (~500 in To
    /// The Max).
    fn column_has_valid_biome(&mut self, x: i32, z: i32, min_y: i32, max_y: i32) -> bool {
        let (qx, qz, qmin, qmax) = (x >> 2, z >> 2, min_y >> 2, max_y >> 2);
        if qmin > qmax {
            return false;
        }
        let pipeline = self.pipeline;
        let mut resolver = pipeline.source.resolver(
            &pipeline.climate,
            pipeline.router.get(RouterField::Erosion).as_ref(),
        );
        let context = &mut self.worker.biome_context;
        let climate_buffers = &mut self.worker.climate_buffers;
        let volume = resolver
            .prepare_volume_with_buffers(
                context,
                [qx, qmin, qz],
                [1, qmax - qmin + 1, 1],
                climate_buffers,
            )
            .ok()
            .flatten();
        let found = (qmin..=qmax).any(|qy| {
            let id = resolver
                .sample_prepared(context, volume.as_ref(), [qx, qy, qz])
                .ok()
                .and_then(|name| pipeline.data.biome_id(name))
                .unwrap_or(BiomeId(0));
            self.valid.contains(&id)
        });
        if let Some(volume) = volume {
            volume.recycle(climate_buffers);
        }
        found
    }
}
impl<R: RandomSource + 'static> super::super::structure::start::StartContext
    for StructureQueries<'_, R>
where
    R::Positional: Clone + Send + Sync,
{
    fn alias(&self) -> LevelAlias {
        self.worker.alias.clone()
    }
    fn is_old_chunk(&self, chunk: ChunkPos) -> bool {
        self.pipeline
            .old_world
            .get()
            .is_some_and(|world| world.is_old_chunk(chunk.x, chunk.z))
    }
    fn prefetch_old_chunks(&self, chunks: &mut [ChunkPos]) {
        if let Some(world) = self.pipeline.old_world.get() {
            world.prefetch_old_chunks(chunks);
        }
    }
    fn may_have_saved_start(&self, chunk: ChunkPos, names: &[String]) -> bool {
        self.pipeline
            .old_world
            .get()
            .is_none_or(|world| world.may_have_saved_start(chunk.x, chunk.z, names))
    }
    fn saved_starts(&self, chunk: ChunkPos) -> Vec<super::super::blending::SavedStart> {
        self.pipeline
            .old_world
            .get()
            .map(|world| world.saved_starts(chunk.x, chunk.z))
            .unwrap_or_default()
    }
    fn seed(&self) -> i64 {
        self.pipeline.seed
    }
    fn sea_level(&self) -> i32 {
        self.pipeline.settings.sea_level
    }
    fn monument_offset(&self) -> Option<i32> {
        self.pipeline.data.tectonic_settings().monument_offset
    }
    fn generator_min_y(&self) -> i32 {
        if self.pipeline.flat.is_some() {
            0
        } else {
            self.pipeline.settings.noise_min_y
        }
    }
    fn base_column(&mut self, x: i32, z: i32, kind: HeightmapType) -> Vec<bool> {
        self.pipeline.base_column(self.worker, x, z, kind)
    }
    fn base_columns_by(
        &mut self,
        x: i32,
        z: i32,
        count: usize,
        kind: &dyn Fn(usize) -> HeightmapType,
    ) -> Vec<Vec<bool>> {
        self.pipeline
            .base_columns_by(self.worker, x, z, count, kind)
    }
    fn noise_column_into(
        &mut self,
        x: i32,
        z: i32,
        column: &mut dyn super::super::structure::start::NoiseColumnTarget,
    ) {
        self.pipeline.noise_blocks_into(self.worker, x, z, column)
    }
    fn cold_enough_to_snow(&mut self, biome: BiomeId, pos: [i32; 3]) -> bool {
        let sea = self.pipeline.settings.sea_level;
        self.worker.temperatures[biome.0 as usize]
            .cold_enough_to_snow(BlockPos::new(pos[0], pos[1], pos[2]), sea)
    }
    fn generation(&self) -> WorldGenerationContext {
        self.pipeline.generation()
    }
    fn noise_biome(&mut self, quart: [i32; 3]) -> BiomeId {
        if let Some(&id) = self.worker.structure_biomes.get(&quart) {
            return id;
        }
        let id = self.noise_biomes(&[quart])[0];
        if self.worker.structure_biomes.len() >= 1 << 13 {
            self.worker.structure_biomes.clear();
        }
        self.worker.structure_biomes.insert(quart, id);
        id
    }
    fn noise_biomes(&mut self, quarts: &[[i32; 3]]) -> Vec<BiomeId> {
        let mut resolver = self.pipeline.source.resolver(
            &self.pipeline.climate,
            self.pipeline.router.get(RouterField::Erosion).as_ref(),
        );
        quarts
            .iter()
            .map(|&quart| {
                resolver
                    .sample(&mut self.worker.carver_context, quart)
                    .ok()
                    .and_then(|name| self.pipeline.data.biome_id(name))
                    .unwrap_or(BiomeId(0))
            })
            .collect()
    }
    /// `None` is `/place structure`'s `biome -> true`: every biome the bundle
    /// knows counts as valid.
    fn set_valid_biomes(&mut self, biomes: Option<&BTreeSet<BiomeId>>) {
        self.valid = match biomes {
            Some(biomes) => biomes.clone(),
            None => (0..self.pipeline.data.biome_names().len() as u32)
                .map(BiomeId)
                .collect(),
        };
    }
}
