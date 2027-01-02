//! `SeededPipeline` implementation for `Pipeline<R>`.
use super::*;

impl<R: RandomSource + 'static> SeededPipeline for Pipeline<R>
where
    R::Positional: Clone + Send + Sync,
{
    fn generate(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Result<ProtoChunk, GeneratorError> {
        Pipeline::generate(self, worker, pos)
    }
    fn decorate(
        &self,
        worker: &mut WorkerState,
        region: &mut [ProtoChunk; 9],
    ) -> Result<DecorateStats, GeneratorError> {
        // A chunk a declining generator owns that asks for no features places no biome features:
        // its structure pieces alone, or nothing.
        let center = region[4].position();
        let stages = self
            .mod_terrain
            .as_ref()
            .and_then(|terrain| terrain.decoration_stages(&worker.alias, center));
        let decoration = match stages.filter(|s| !s.features) {
            Some(s) if s.structures => &self.decoration_pieces,
            Some(_) => &None,
            None => &self.decoration,
        };
        if region[4].terrain.is_upgrading() {
            self.bake_beside_neighbours(region)?;
        }
        match decoration {
            Some(decoration) => {
                // The center's stages already selected the pass. A neighbouring chunk may
                // keep different stages, even if the generator declined the center.
                let mut clip = super::super::generator_decoration::DecorationClip::default();
                if let Some(terrain) = &self.mod_terrain {
                    for (slot, chunk) in region.iter().enumerate() {
                        if slot != 4
                            && let Some(stages) =
                                terrain.decoration_stages(&worker.alias, chunk.position())
                        {
                            clip.restrict(slot, stages);
                        }
                    }
                }
                // An aliased edge can supply extra references for a structures-only pass.
                let structures = self
                    .structures
                    .as_ref()
                    .filter(|_| stages.is_none_or(|s| s.structures));
                let mut random = self.region_random_at(center);
                decoration.decorate(
                    &self.data,
                    self.seed,
                    self.feature_seed_salt(),
                    self.dimension.as_deref(),
                    self.generation(),
                    worker,
                    region,
                    clip,
                    &mut random,
                    structures,
                )
            }
            // A mod's level that asks for neither structures nor features has nothing to place.
            None if self.mod_terrain.is_some() => {
                region[4]
                    .terrain
                    .update_retro_gen_status(PreLightChunkStage::Features.status());
                region[4]
                    .terrain
                    .set_generation_stage(PreLightChunkStage::Features);
                region[4].set_decorated();
                Ok(DecorateStats::default())
            }
            None => Err(resource("decoration resources were not loaded")),
        }
    }
    fn has_mod_terrain(&self) -> bool {
        self.mod_terrain.is_some()
    }
    fn data(&self) -> &Arc<GeneratorData> {
        &self.data
    }
    fn release_caches(&self) {
        self.biome_cache.clear();
        self.lattice_cache.clear();
        self.surface_levels.clear();
        self.carver_cache.clear();
    }
    fn gpu_parts(&self) -> Result<gpu::Parts<'_>, String> {
        self.gpu_level()
    }
    fn gpu_prepare(&self, worker: &mut WorkerState, pos: ChunkPos) -> Option<gpu::Prepared> {
        self.gpu_prepare_chunk(worker, pos)
    }
    fn gpu_proto(
        &self,
        tile: &gpu::Tile,
        pos: ChunkPos,
        prepared: gpu::Prepared,
    ) -> Result<ProtoChunk, GeneratorError> {
        self.gpu_proto_chunk(tile, pos, prepared)
    }
    fn cache_census(&self) -> CacheCensus {
        let (biome_chunks, biome_bytes) = self.biome_cache.census();
        let (start_chunks, start_lists) = self
            .structures
            .as_ref()
            .map_or((0, 0), |s| s.start_census());
        CacheCensus {
            biome_chunks,
            biome_bytes,
            carver_entries: self.carver_cache.len(),
            start_chunks,
            start_lists,
        }
    }
    fn end_island_origins(&self, chunk: ChunkPos) -> Vec<[i32; 3]> {
        let Some(decoration) = &self.decoration else {
            return Vec::new();
        };
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let mut context = SamplerContext::cached();
        let feature_seed = self.seed ^ self.feature_seed_salt();
        decoration.origins(feature_seed, chunk, |position| {
            let quart = [position[0] >> 2, position[1] >> 2, position[2] >> 2];
            resolver.sample(&mut context, quart).ok() == Some("minecraft:small_end_islands")
        })
    }
    fn sea_level(&self) -> i32 {
        self.settings.sea_level
    }
    fn sibling(&self) -> Arc<dyn SeededPipeline> {
        Arc::new(Pipeline {
            core: self.core.clone(),
            structures: self
                .structures
                .as_ref()
                .map(super::super::generator_structures::StructureState::sibling),
            manual_structures: std::sync::OnceLock::new(),
            // The shared biome cache holds biomes blended with it.
            old_world: self.old_world.clone(),
        })
    }
    fn reseeded(&self, seed: i64) -> Option<Result<OverworldGenerator, GeneratorError>> {
        let recipe = self.recipe.get()?;
        let built = OverworldGenerator::from_stem(
            self.data.clone(),
            seed,
            &recipe.stem,
            recipe.with_structures,
            recipe.regions.clone(),
            None,
            recipe.coordinate_map.clone(),
            recipe.dimension.as_deref(),
        );
        let salt = self.feature_seed_salt();
        Some(built.map(|generator| {
            let generator = match &recipe.dimension {
                Some(dimension) => generator.with_chunk_shaper(dimension, seed),
                None => generator,
            };
            if salt != 0 {
                generator.set_feature_seed_salt(salt);
            }
            if let Some(selector) = self
                .structures
                .as_ref()
                .and_then(|s| s.registry.spread_seed.get())
            {
                generator.set_spread_seed(selector.clone());
            }
            generator
        }))
    }
    fn mod_mobs_at(&self, pos: ChunkPos) -> Option<bool> {
        self.mod_terrain
            .as_ref()
            .map(|terrain| terrain.mobs_at(pos))
    }
    fn disable_mob_generation(&self) -> bool {
        self.settings.disable_mob_generation
    }
    fn flat(&self) -> bool {
        self.flat.is_some()
    }
    fn flat_without_features(&self) -> bool {
        self.flat.as_ref().is_some_and(|flat| !flat.features)
    }
    fn level(&self) -> (i32, i32) {
        (self.settings.level_min_y, self.settings.level_height)
    }
    fn structure_references(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Vec<Arc<super::super::structure::start::StructureStart>> {
        match &self.structures {
            Some(structures) => structures.references(
                &mut StructureQueries {
                    pipeline: self,
                    worker,
                    valid: BTreeSet::new(),
                },
                pos,
            ),
            None => Vec::new(),
        }
    }
    fn structure_starts(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Vec<Arc<super::super::structure::start::StructureStart>> {
        match &self.structures {
            Some(structures) => structures
                .starts_at(
                    &mut StructureQueries {
                        pipeline: self,
                        worker,
                        valid: BTreeSet::new(),
                    },
                    pos,
                )
                .to_vec(),
            None => Vec::new(),
        }
    }
    fn cached_structure_starts(
        &self,
        pos: ChunkPos,
    ) -> Option<Vec<Arc<super::super::structure::start::StructureStart>>> {
        match &self.structures {
            Some(structures) => structures
                .cached_starts_at(pos)
                .map(|starts| starts.to_vec()),
            None => Some(Vec::new()),
        }
    }
    fn structure_start(
        &self,
        worker: &mut WorkerState,
        structure: &str,
        chunk: ChunkPos,
    ) -> Option<Arc<super::super::structure::start::StructureStart>> {
        self.placement_structures()?
            .structure_start(
                &mut StructureQueries {
                    pipeline: self,
                    worker,
                    valid: BTreeSet::new(),
                },
                structure,
                chunk,
            )
            .map(Arc::new)
    }
    fn unsupported_features(&self) -> Vec<(String, String)> {
        self.decoration
            .as_ref()
            .map(|decoration| decoration.unsupported())
            .unwrap_or_default()
    }
    fn use_saved_start(
        &self,
        worker: &mut WorkerState,
        chunk: ChunkPos,
        structure: &str,
        pieces: &[serde_json::Value],
    ) -> Result<(), String> {
        let structures = (self.structures.as_ref()).ok_or("structures were not loaded")?;
        let mut queries = StructureQueries {
            pipeline: self,
            worker,
            valid: BTreeSet::new(),
        };
        structures.use_saved_start(&mut queries, chunk, structure, pieces)
    }
    fn set_saved_starts(&self, source: Arc<SavedStructureStarts>) {
        if let Some(structures) = &self.structures {
            structures.set_saved_starts(source);
        }
    }
    fn set_piece_filter(&self, shaper: Arc<dyn horizon_core::chunk_shape::ChunkShaper>) {
        if let Some(structures) = &self.structures {
            structures.set_piece_filter(shaper);
        }
    }
    fn set_spread_seed(
        &self,
        selector: std::sync::Arc<dyn super::super::structure::start::SpreadSeed>,
    ) {
        if let Some(structures) = &self.structures {
            let _ = structures.registry.spread_seed.set(selector);
        }
    }
    fn forget_structure_starts(&self) {
        if let Some(structures) = &self.structures {
            structures.forget_starts();
        }
    }
    fn forget_structure_starts_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        if let Some(structures) = &self.structures {
            structures.forget_starts_of(which);
        }
    }
    fn forget_samples_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.biome_cache.forget(which);
        self.carver_cache.forget(which);
    }
    #[cfg(test)]
    fn may_start_answers(&self, worker: &mut WorkerState, chunk: ChunkPos) -> Vec<(String, bool)> {
        match &self.structures {
            Some(structures) => structures.may_start_answers(
                &mut StructureQueries {
                    pipeline: self,
                    worker,
                    valid: BTreeSet::new(),
                },
                chunk,
            ),
            None => Vec::new(),
        }
    }
    fn ring_positions(
        &self,
        worker: &mut WorkerState,
        set: &str,
        keep_searching: &dyn Fn() -> bool,
    ) -> Option<Vec<ChunkPos>> {
        self.structures.as_ref()?.ring_positions(
            &mut StructureQueries {
                pipeline: self,
                worker,
                valid: BTreeSet::new(),
            },
            set,
            keep_searching,
        )
    }
    fn nearest_ring_position(
        &self,
        worker: &mut WorkerState,
        set: &str,
        at: [i32; 2],
    ) -> Option<ChunkPos> {
        self.structures.as_ref()?.nearest_ring_position(
            &mut StructureQueries {
                pipeline: self,
                worker,
                valid: BTreeSet::new(),
            },
            set,
            at,
        )
    }
    fn region_random(
        &self,
        center: ChunkPos,
    ) -> Box<dyn super::super::structure::legacy::PieceRandom> {
        Box::new(self.region_random_at(center))
    }
    fn spawn_position(&self) -> Result<[i32; 2], GeneratorError> {
        self.spawn_column()
    }
    fn locate(
        &self,
        worker: &mut WorkerState,
        names: &[String],
        from: [i32; 3],
        radius: i32,
        skip: &dyn Fn(&str, ChunkPos) -> bool,
    ) -> Option<(String, [i32; 3])> {
        self.structures.as_ref()?.locate(
            &mut StructureQueries {
                pipeline: self,
                worker,
                valid: BTreeSet::new(),
            },
            names,
            from,
            radius,
            skip,
        )
    }
    fn camp_map_candidates(&self, center: ChunkPos) -> Vec<ChunkPos> {
        let Some(state) = &self.structures else {
            return Vec::new();
        };
        let registry = &state.registry;
        let Some(set) = registry
            .sets
            .iter()
            .find(|set| set.name == "minecraft:abandoned_camp")
        else {
            return Vec::new();
        };
        let Some(spacing) = set.spacing() else {
            return Vec::new();
        };
        // Never invoke a mod's placement callbacks speculatively. Use only the
        // original seed: a salted frontier can leave older chunks on that grid.
        if !registry.can_batch_spread(set) {
            return Vec::new();
        }
        // All eight camp destinations share one radius-50 spread. Visit
        // nearby cells first so a search during startup can use a prefix.
        spiral_around(50)
            .filter_map(|[dx, dz]| {
                registry.potential_chunk(
                    set,
                    self.seed,
                    center.x + spacing * dx,
                    center.z + spacing * dz,
                )
            })
            .collect()
    }
    fn set_old_world(&self, world: Arc<dyn super::super::blending::OldWorld>) {
        let _ = self.old_world.set(world);
    }
    fn set_feature_seed_salt(&self, salt: i64) {
        self.feature_seed_salt
            .store(salt, std::sync::atomic::Ordering::Relaxed);
    }
    fn feature_seed_salt(&self) -> i64 {
        self.feature_seed_salt
            .load(std::sync::atomic::Ordering::Relaxed)
    }
    /// `NoiseBasedChunkGenerator.addDebugScreenInfo`: the labelled values of
    /// the settings' `debug_functions` at `feet`, three decimals each.
    fn debug_density_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        let mut context = SamplerContext::cached();
        self.debug_density
            .iter()
            .map(|(label, sampler)| {
                let value = sampler.sample_value(&mut context, feet).ok()?;
                Some((label.to_string(), format!("{:.3}", f64::from(value))))
            })
            .collect::<Option<_>>()
            .unwrap_or_default()
    }
    /// `BiomeSource.addDebugInfo`: a multi-noise source's biome builder bands
    /// (`MultiNoiseBiomeSource.addDebugInfo`), the climate sampled at the
    /// feet's quart with a caching context; the other sources add nothing.
    fn debug_climate_facts(&self, feet: [i32; 3]) -> Vec<(String, String)> {
        if !matches!(
            self.source,
            ResolvedBiomeSource::MultiNoise(_) | ResolvedBiomeSource::Regions(_)
        ) {
            return Vec::new();
        }
        let quart = feet.map(|v| v >> 2);
        self.climate
            .sample(&mut SamplerContext::cached(), quart)
            .map_or_else(
                |_| Vec::new(),
                |target| {
                    super::super::climate::biome_builder_facts(target)
                        .map(|(name, value)| (name.to_owned(), value))
                        .into()
                },
            )
    }
    fn find_closest_biome(
        &self,
        worker: &mut WorkerState,
        search: &BiomeSearch<'_>,
    ) -> Option<(String, [i32; 3])> {
        // BiomeSource.findClosestBiome3d.
        let candidates: BTreeSet<&str> = self
            .source
            .possible_biomes()
            .into_iter()
            .filter(|name| (search.allowed)(name))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let ys = out_from_origin(
            search.origin[1],
            search.min_y + 1,
            search.max_y + 1,
            search.vertical,
        );
        let radius = search.radius.div_euclid(search.horizontal);
        for [sx, sz] in spiral_around(radius) {
            let x = search.origin[0].wrapping_add(sx.wrapping_mul(search.horizontal));
            let z = search.origin[2].wrapping_add(sz.wrapping_mul(search.horizontal));
            for &y in &ys {
                let quart = [x >> 2, y >> 2, z >> 2];
                let Ok(name) = resolver.sample(&mut worker.carver_context, quart) else {
                    continue;
                };
                if candidates.contains(name) {
                    return Some((name.to_owned(), [x, y, z]));
                }
            }
        }
        None
    }
    fn surface_sample(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        spans: Option<&mut Vec<(i32, i32, BlockStateId)>>,
    ) -> Option<SurfaceSample> {
        self.surface_sample_impl(worker, x, z, spans)
    }
    fn lod_grid(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        width: i32,
        side: usize,
        approximate: bool,
    ) -> Result<Vec<LodColumn>, GeneratorError> {
        self.lod_grid_impl(worker, x, z, width, side, approximate)
    }
    fn map_climate(&self) -> Option<(&ClimateSampler, ClimateSearch<'_, String>)> {
        let ResolvedBiomeSource::MultiNoise(source) = &self.source else {
            return None;
        };
        Some((&self.climate, source.parameters().searcher()))
    }
    fn noise_biomes(&self, worker: &mut WorkerState, quarts: &[[i32; 3]]) -> Vec<Option<String>> {
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        quarts
            .iter()
            .map(|&quart| {
                resolver
                    .sample(&mut worker.carver_context, quart)
                    .ok()
                    .map(str::to_owned)
            })
            .collect()
    }
    fn jigsaw_pieces(
        &self,
        worker: &mut WorkerState,
        query: &JigsawQuery<'_>,
    ) -> Option<JigsawPieces> {
        // JigsawPlacement.generateJigsaw: addPieces with no heightmap
        // projection, MaxDistance(128), no aliases, no padding and
        // waterlogging applied. The pieces draw from the GenerationContext's
        // random, seeded from the level seed and the position's chunk, not
        // from the level random.
        let structures = self.placement_structures()?;
        let mut random = horizon_core::random::WorldgenRandom::new(LegacyRandom::new(0));
        random.set_large_feature_seed(self.seed, query.position[0] >> 4, query.position[2] >> 4);
        let aliases = BTreeMap::new();
        let config = super::super::structure::jigsaw::JigsawConfig {
            start_pool: query.pool,
            start_jigsaw: Some(query.target),
            max_depth: query.max_depth,
            use_expansion_hack: false,
            project_to: None,
            max_distance: [128, 128],
            aliases: &aliases,
            padding: [0, 0],
            waterlogging: true,
        };
        let (_, pieces) = super::super::structure::jigsaw::assemble(
            &config,
            &mut StructureQueries {
                pipeline: self,
                worker,
                valid: BTreeSet::new(),
            },
            &structures.registry.pools,
            &structures.resources,
            &structures.bindings,
            &mut random,
            query.position,
        )?;
        Some(JigsawPieces {
            pieces,
            resources: structures.resources.clone(),
        })
    }
}
