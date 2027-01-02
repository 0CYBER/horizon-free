//! Seeded worldgen pipeline construction, chunk terrain fill, biomes and carvers.
use super::*;

/// `ProtoChunk.fillNoiseBiomesFromNoise` of an upgrading chunk: only y -64..-1 is sampled,
/// where a biome that is not one of the new cave biomes gives way to the old one at y 0.
pub(super) fn upgrading_biomes(
    saved: &[[Option<BiomeId>; 64]],
    generated: &BiomeChunk<BiomeId>,
    level_min_y: i32,
    names: &[Arc<str>],
) -> Result<BiomeChunk<BiomeId>, String> {
    let mut out = generated.clone();
    for (index, saved) in saved.iter().enumerate() {
        let Some(mut values) = out.section(index).copied() else {
            break;
        };
        for (value, saved) in values.iter_mut().zip(saved) {
            *value = saved.unwrap_or(*value);
        }
        out.set_section(index, values);
    }
    let min_y = level_min_y.max(-64);
    if min_y < 0 {
        out.fill_with_retrogen(
            min_y,
            -1,
            true,
            |quart| Ok::<_, String>(*generated.noise_biome(quart)),
            |id| names.get(id.0 as usize).map(AsRef::as_ref),
        )
        .map_err(|e| format!("{e:?}"))?;
    }
    Ok(out)
}

/// `NoiseGeneratorSettings`' `default_block` and `default_fluid`: a block state
/// in 26.3's form, the id alone or `{"id", "properties"}`.
pub(super) fn state(
    codec: &crate::registry::BlockStateJsonCodec,
    raw: &Value,
) -> Result<BlockStateId, GeneratorError> {
    codec
        .decode(&raw.to_string(), false)
        .map_err(|e| resource(format!("block state {raw}: {e}")))
}

impl<R: RandomSource + 'static> Pipeline<R>
where
    R::Positional: Clone + Send + Sync,
{
    pub(super) fn new(
        data: Arc<GeneratorData>,
        seed: i64,
        random: R,
        generator: &Value,
        settings_json: &Value,
        with_structures: bool,
        level: Option<(i32, i32)>,
        regions: Option<&RegionLayout>,
    ) -> Result<Self, GeneratorError> {
        Self::new_mapped(
            data,
            seed,
            random,
            generator,
            settings_json,
            with_structures,
            level,
            regions,
            None,
        )
    }
    /// [`Self::new`] for a level whose noises read at `coordinate_map`'s columns.
    pub(super) fn new_mapped(
        data: Arc<GeneratorData>,
        seed: i64,
        mut random: R,
        generator: &Value,
        settings_json: &Value,
        with_structures: bool,
        level: Option<(i32, i32)>,
        regions: Option<&RegionLayout>,
        coordinate_map: Option<std::sync::Arc<dyn horizon_core::density::CoordinateMap>>,
    ) -> Result<Self, GeneratorError> {
        let registry = data.registry();
        let root = random.fork_positional();
        let DecodedNoiseSettings {
            external_density,
            settings,
            router,
            debug_density,
            corner_densities,
            aquifer,
            rule,
            spawn_target,
        } =
            data.decode_noise_settings_mapped(settings_json, seed, level, coordinate_map.clone())?;
        let preliminary = router.get(RouterField::ChunkSurfaceLevel).clone();
        let mut source_json = generator["biome_source"].to_string();
        let definition = data.source_catalog.decode(&source_json)?;
        let source = definition
            .resolve(&data.presets, seed)
            .map_err(|e| resource(format!("biome source: {e}")))?;
        // Only the multi-noise presets (Overworld, Nether) take regions, not inline point lists.
        let source = if definition.uses_regions() {
            source
                .with_regions(regions, &root)
                .map_err(|e| resource(format!("biome regions: {e}")))?
        } else {
            source
        };
        // Regions add biomes, so their decoration is cached apart from the bare preset's.
        if let ResolvedBiomeSource::Regions(layered) = &source {
            for biome in layered.biomes() {
                source_json.push(' ');
                source_json.push_str(biome);
            }
        }
        let climate = router.climate_sampler();
        let mut noises = BTreeMap::new();
        for (name, json) in &data.noises {
            let noise: Arc<dyn Noise> = Arc::new(
                decode_noise(json)?
                    .create(&mut root.from_hash_of(name))
                    .map_err(DecodeError::from)?,
            );
            noises.insert(name.clone(), noise);
        }
        let noise = |name: &str| -> Result<Arc<dyn Noise>, GeneratorError> {
            noises
                .get(name)
                .cloned()
                .ok_or_else(|| resource(format!("missing noise {name}")))
        };
        // The surface's noises read block columns as they are, so a coordinate map wraps them
        // whole; the extensions scale theirs first and map the column themselves.
        let mapped = |noise: Arc<dyn Noise>| -> Arc<dyn Noise> {
            match &coordinate_map {
                Some(map) => Arc::new(super::super::mapped_noise::MappedNoise::new(
                    noise,
                    map.clone(),
                )),
                None => noise,
            }
        };
        let surface = MaterialSurface::new(
            root.clone(),
            ClayBandBlocks::from_registry(registry).ok_or_else(|| resource("clay bands"))?,
            mapped(noise("minecraft:clay_bands_offset")?),
            mapped(noise("minecraft:surface")?),
            mapped(noise("minecraft:surface_secondary")?),
        );
        let default = |name: &str| {
            registry
                .default_state(name)
                .ok_or_else(|| resource(format!("missing block {name}")))
        };
        let extensions = MaterialExtensions::new(
            root.clone(),
            ExtensionBlocks {
                default: settings.default_block,
                water: default("minecraft:water")?,
                packed_ice: default("minecraft:packed_ice")?,
                snow: default("minecraft:snow_block")?,
            },
            ExtensionNoises {
                badlands_surface: noise("minecraft:badlands_surface")?,
                badlands_pillar: noise("minecraft:badlands_pillar")?,
                badlands_roof: noise("minecraft:badlands_pillar_roof")?,
                iceberg_surface: noise("minecraft:iceberg_surface")?,
                iceberg_pillar: noise("minecraft:iceberg_pillar")?,
                iceberg_roof: noise("minecraft:iceberg_pillar_roof")?,
            },
            settings.sea_level,
        )
        .with_coordinate_map(coordinate_map.clone());
        // Surface rules' `noise_threshold` conditions read these at block columns too.
        let noises: BTreeMap<String, Arc<dyn Noise>> = noises
            .into_iter()
            .map(|(name, noise)| (name, mapped(noise)))
            .collect();
        let picker = GlobalFluidPicker::new(
            settings.sea_level,
            settings.default_fluid,
            default("minecraft:lava")?,
            default("minecraft:air")?,
        );
        let core = PipelineCore {
            external_density,
            coordinate_map,
            zoom: BiomeZoom::new(obfuscate_seed(seed)),
            data,
            seed,
            settings,
            root,
            router,
            climate,
            aquifer,
            rule,
            preliminary,
            source,
            surface,
            noises,
            extensions,
            picker,
            biome_cache: BiomeCache::new(),
            lattice_cache: LatticeCache::new(),
            surface_levels: Default::default(),
            biome_work: ChunkWork::new(),
            carver_cache: CarverCache::new(),
            decoration: None,
            decoration_pieces: None,
            spawn_target,
            feature_seed_salt: std::sync::atomic::AtomicI64::new(0),
            debug_density,
            corner_densities,
            spawn_position: std::sync::OnceLock::new(),
            flat: None,
            mod_terrain: None,
            recipe: std::sync::OnceLock::new(),
            dimension: None,
        };
        let mut pipeline = Self {
            core: Arc::new(core),
            structures: None,
            manual_structures: std::sync::OnceLock::new(),
            old_world: std::sync::OnceLock::new(),
        };
        pipeline.decoration = pipeline
            .data
            .decoration_for(&source_json, &pipeline.source)?;
        if with_structures {
            let possible = pipeline
                .source
                .possible_biomes()
                .into_iter()
                .filter_map(|name| pipeline.data.biome_id(name))
                .collect();
            // The ring searches read the level's biomes, which a coordinate map moves: a mapped
            // level keeps its own rings, not the ones shared by seed and generator.
            let rings = if pipeline.coordinate_map.is_some() {
                Arc::new(std::sync::OnceLock::new())
            } else {
                pipeline.data.rings_for(seed, generator)
            };
            pipeline.structures = super::super::generator_structures::StructureState::new(
                &pipeline.data,
                &possible,
                rings,
            )?;
            if let Some(state) = pipeline.structures.as_mut() {
                state.fixed_biome = generator["biome_source"]["type"] == "minecraft:fixed";
            }
            // ChunkGenerator.createState reads getOrigin: a noise generator
            // answers the chunk of its NoiseSpawnFinder position, others
            // chunk 0 0. Only a dimension-origin structure set reads it.
            if pipeline
                .structures
                .as_ref()
                .is_some_and(|state| state.needs_dimension_origin())
                && let Ok([x, z]) = pipeline.spawn_column()
            {
                let origin = ChunkPos::new(x >> 4, z >> 4);
                if let Some(state) = pipeline.structures.as_mut() {
                    state.set_dimension_origin(origin);
                }
            }
        }
        Ok(pipeline)
    }
    pub(super) fn with_structure_candidates(
        mut self,
        level: Option<&str>,
        generator: &Value,
    ) -> Result<Self, GeneratorError> {
        if let (Some(level), Some(state)) = (level, &mut self.structures) {
            state.registry.bind_candidate_selectors(level, generator)?;
        }
        Ok(self)
    }
    pub(super) fn with_dimension(mut self, dimension: Option<&str>) -> Self {
        self.dimension = dimension.map(str::to_owned);
        self
    }
    /// `NoiseBasedChunkGenerator.getOrigin`'s spawn column: the
    /// NoiseSpawnFinder position, or 0 0 when the noise settings have no
    /// spawn target (`ChunkGenerator.getOrigin`). Cached.
    pub(super) fn spawn_column(&self) -> Result<[i32; 2], GeneratorError> {
        if let Some(position) = self.spawn_position.get() {
            return Ok(*position);
        }
        // ChunkGenerator.getOrigin is 0 0 without a spawn target.
        let position = if self.spawn_target.is_empty() {
            [0, 0]
        } else {
            find_spawn_position(&self.spawn_target, &mut SamplerContext::cached())
                .map_err(|e| GeneratorError::Stage("spawn search", e.to_string()))?
        };
        Ok(*self.spawn_position.get_or_init(|| position))
    }
    /// Manual placement reads the registry without enabling the automatic
    /// structure state, its placement sets, starts or locate searches.
    pub(super) fn placement_structures(
        &self,
    ) -> Option<&super::super::generator_structures::StructureState> {
        self.structures.as_ref().or_else(|| {
            self.manual_structures
                .get_or_init(|| {
                    super::super::generator_structures::StructureState::new(
                        &self.data,
                        &BTreeSet::new(),
                        Arc::new(std::sync::OnceLock::new()),
                    )
                    .ok()
                    .flatten()
                })
                .as_ref()
        })
    }
    pub(super) fn generation(&self) -> WorldGenerationContext {
        // `new WorldGenerationContext(generator, level)`: the larger minimum Y and the smaller
        // height of the generator and the level (`FlatLevelSource`: 0 and 384).
        if self.flat.is_some() {
            return WorldGenerationContext::new(
                self.settings.level_min_y.max(0),
                self.settings.level_height.min(384),
                self.settings.sea_level,
            );
        }
        WorldGenerationContext::new(
            self.settings.noise_min_y,
            self.settings.noise_height,
            self.settings.sea_level,
        )
    }
    /// `Blender.of(region)` for the chunk at `pos`.
    pub(super) fn blender_at(&self, pos: ChunkPos) -> Arc<super::super::blending::Blender> {
        fn empty_blender() -> Arc<super::super::blending::Blender> {
            static EMPTY: OnceLock<Arc<super::super::blending::Blender>> = OnceLock::new();
            EMPTY
                .get_or_init(|| Arc::new(super::super::blending::Blender::empty()))
                .clone()
        }
        // `SharedConstants.DEBUG_DISABLE_BLENDING`.
        static DISABLED: OnceLock<bool> = OnceLock::new();
        if *DISABLED.get_or_init(|| std::env::var_os("HORIZON_DISABLE_BLENDING").is_some()) {
            return empty_blender();
        }
        let Some(world) = self.old_world.get() else {
            return empty_blender();
        };
        let blender = super::super::blending::Blender::of(world.as_ref(), pos);
        if blender.is_empty() {
            empty_blender()
        } else {
            Arc::new(blender)
        }
    }
    pub(super) fn biome_chunk(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Result<Arc<BiomeChunk<BiomeId>>, GeneratorError> {
        self.biome_chunk_or_busy(worker, pos, true)
            .map(|chunk| chunk.expect("waited for the builder"))
    }
    /// The chunk's biomes, built here if no other thread is building them.
    /// With `wait` false, None when another thread is building them now.
    pub(super) fn biome_chunk_or_busy(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
        wait: bool,
    ) -> Result<Option<Arc<BiomeChunk<BiomeId>>>, GeneratorError> {
        if let Some(chunk) = self.biome_cache.get(&(pos.x, pos.z)) {
            return Ok(Some(chunk));
        }
        // An old chunk keeps the biomes it was saved with.
        if let Some(old) = self
            .old_world
            .get()
            .and_then(|world| world.old_biomes(pos.x, pos.z))
        {
            return Ok(Some(old));
        }
        let work = self.biome_work.at((pos.x, pos.z));
        let _work = if wait {
            work.lock().unwrap()
        } else {
            match work.try_lock() {
                Ok(guard) => guard,
                Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
                Err(std::sync::TryLockError::Poisoned(error)) => panic!("{error}"),
            }
        };
        if let Some(chunk) = self.biome_cache.get(&(pos.x, pos.z)) {
            return Ok(Some(chunk));
        }
        let (min, height) = (self.settings.level_min_y, self.settings.level_height);
        let mut chunk = BiomeChunk::new(pos, min, height, BiomeId(0)).map_err(stage("biomes"))?;
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let context = &mut worker.biome_context;
        let climate_buffers = &mut worker.climate_buffers;
        context.capture_lattice();
        let volume = resolver.prepare_volume_with_buffers(
            context,
            [
                pos.x.wrapping_shl(4) >> 2,
                min >> 2,
                pos.z.wrapping_shl(4) >> 2,
            ],
            [4, height >> 2, 4],
            climate_buffers,
        );
        let lattice = context.take_lattice_capture();
        let volume = volume.map_err(stage("biomes"))?;
        if !lattice.is_empty() {
            self.lattice_cache.insert((pos.x, pos.z), Arc::new(lattice));
        }
        let ids = &self.data.biome_ids;
        let blender = self.blender_at(pos);
        // Names point into the source's parameter list: neighbouring quarts
        // mostly resolve to the same entry, so skip the map lookup for it.
        let mut last: Option<(*const str, BiomeId)> = None;
        let fill_result = chunk.fill(min, min + height - 1, |quart| -> Result<BiomeId, String> {
            // `Blender.getBiomeResolver`: an old chunk's biome near it.
            if !blender.is_empty()
                && let Some(old) = blender.blend_biome(quart[0], quart[1], quart[2])
            {
                return Ok(old);
            }
            let name = resolver
                .sample_prepared(context, volume.as_ref(), quart)
                .map_err(|e| e.to_string())?;
            if let Some((pointer, id)) = last
                && std::ptr::eq(pointer, name)
            {
                return Ok(id);
            }
            let id = ids.get(name).copied().ok_or_else(|| name.to_owned())?;
            last = Some((name as *const str, id));
            Ok(id)
        });
        if let Some(volume) = volume {
            volume.recycle(climate_buffers);
        }
        fill_result.map_err(stage("biomes"))?;
        self.apply_mod_biomes(pos, &mut chunk)
            .map_err(stage("biomes"))?;
        // `upscaleBiomes` and the surface of the chunks beside an old one read what its upgrade
        // makes of its biomes, not what would generate there.
        if let Some(saved) = self
            .old_world
            .get()
            .and_then(|world| world.upgrading_biomes(pos.x, pos.z))
        {
            chunk = upgrading_biomes(&saved, &chunk, min, &self.data.biome_names)
                .map_err(stage("biomes"))?;
        }
        let chunk = Arc::new(chunk);
        self.biome_cache.insert((pos.x, pos.z), chunk.clone());
        Ok(Some(chunk))
    }
    /// The walks of the carvers that start in `origin`, for every chunk around it.
    pub(super) fn carver_paths(
        &self,
        worker: &mut WorkerState,
        origin: ChunkPos,
    ) -> Result<OriginPaths, MaskGenerationError<String>> {
        let key = (origin.x, origin.z);
        if let Some(paths) = worker.carver_paths.get(&key) {
            return Ok(paths.clone());
        }
        if worker.carver_paths.len() >= WORKER_CARVER_LIMIT {
            worker.carver_paths.clear();
        }
        if let Some(paths) = self.carver_cache.get(&key) {
            worker.carver_paths.insert(key, paths.clone());
            return Ok(paths);
        }
        let biome = self
            .carver_biome(worker, origin)
            .map_err(MaskGenerationError::Source)?;
        let seeded = match &self.coordinate_map {
            Some(map) => {
                let [x, z] = map.seed_chunk(origin.x, origin.z);
                ChunkPos::new(x, z)
            }
            None => origin,
        };
        let paths = CarverPaths::from_origin(
            self.seed,
            self.generation(),
            origin,
            seeded,
            &self.data.biome_carvers[biome.0 as usize],
        )?
        .map(Arc::new);
        self.carver_cache.insert(key, paths.clone());
        worker.carver_paths.insert(key, paths.clone());
        Ok(paths)
    }
    pub(super) fn carver_biome(
        &self,
        worker: &mut WorkerState,
        origin: ChunkPos,
    ) -> Result<BiomeId, String> {
        let mut resolver = self.source.resolver(
            &self.climate,
            self.router.get(RouterField::Erosion).as_ref(),
        );
        let quart = [
            origin.x.wrapping_shl(4) >> 2,
            0,
            origin.z.wrapping_shl(4) >> 2,
        ];
        let name = resolver
            .sample(&mut worker.carver_context, quart)
            .map_err(|e| e.to_string())?;
        self.data.biome_id(name).ok_or_else(|| name.to_owned())
    }
    pub(super) fn generate(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
    ) -> Result<ProtoChunk, GeneratorError> {
        let mut context = std::mem::take(&mut worker.terrain_context);
        let result = self.generate_with_context(worker, pos, &mut context);
        // Release chunk-specific bindings and caches even after a sampling error.
        context.reset();
        worker.terrain_context = context;
        result
    }
    /// The block biomes of an upgrading center chunk from the noise biomes the 3x3 holds. Its
    /// old neighbours have their saved ones, which the generator did not know when it baked them.
    pub(super) fn bake_beside_neighbours(
        &self,
        region: &mut [ProtoChunk; 9],
    ) -> Result<(), GeneratorError> {
        let pos = region[4].position();
        let around = region.each_ref().map(|chunk| chunk.biomes.clone());
        let biomes = SurfaceBiomeRegion::new(pos, around, self.zoom).map_err(stage("biomes"))?;
        let baked = bake_biome_columns(
            pos,
            self.settings.level_min_y,
            self.settings.level_height,
            obfuscate_seed(self.seed),
            |[x, z], bottom, count, out| match biomes.chunk(ChunkPos::new(x >> 2, z >> 2)) {
                Some(chunk) => chunk.extend_column([x, z], bottom, count, out),
                None => out.extend((0..count).map(|_| BiomeId(0))),
            },
        )
        .map_err(stage("biomes"))?;
        region[4].baked_biomes = Arc::new(baked);
        region[4].biomes_replaced = false;
        Ok(())
    }
    /// With the native End source there are no badlands/iceberg extensions.
    /// Disabled aquifers with air as their default fluid can only add lava or
    /// air to the default solid, so this constant rule would rewrite each solid
    /// with the state it already has. Check their imported material flags too.
    /// Noise filling already built the WG maps; these writes add no fluid marks.
    pub(super) fn identity_end_surface(&self, pos: ChunkPos) -> bool {
        // A mod's terrain is not the noise's default block.
        if self.mod_terrain.is_some()
            || !matches!(self.source, ResolvedBiomeSource::End(_))
            // At wrapped block coordinates the ordinary biome-region lookup
            // can fail; retain that lookup and its error outside this range.
            || ![pos.x, pos.z].into_iter().all(|c| {
                c.checked_mul(16).is_some_and(|b| {
                    b.checked_sub(16).is_some() && b.checked_add(31).is_some()
                })
            })
            || self.aquifer.is_some()
            || Some(self.settings.default_block)
                != self.data.registry.default_state("minecraft:end_stone")
            || Some(self.settings.default_fluid)
                != self.data.registry.default_state("minecraft:air")
            || !self.data.states.get(self.settings.default_fluid).air
            || !self
                .data
                .registry
                .default_state("minecraft:lava")
                .is_some_and(|lava| self.data.states.get(lava).fluid)
        {
            return false;
        }
        let mut rule = &self.rule;
        // Restrict the shortcut to shallow block references; other rules still
        // run their normal compilation, queries and error handling.
        for _ in 0..32 {
            match rule {
                MaterialRule::Reference(next) => rule = next,
                MaterialRule::Block(state) => return *state == self.settings.default_block,
                _ => return false,
            }
        }
        false
    }
    pub(super) fn generate_with_context(
        &self,
        worker: &mut WorkerState,
        pos: ChunkPos,
        context: &mut SamplerContext,
    ) -> Result<ProtoChunk, GeneratorError> {
        // Taken before anything can panic: the worker outlives a failed job.
        let unfilled = std::mem::take(&mut worker.unfilled);
        let upgrade = worker.upgrade.take();
        let data = &self.data;
        let (mut min, mut height) = (self.settings.noise_min_y, self.settings.noise_height);
        if upgrade.is_some() {
            // `NoiseSettings.clampToHeightAccessor`.
            let top = min.saturating_add(height).min(0);
            min = min.max(-64);
            height = (top - min).max(0);
        }
        let mut clock = std::time::Instant::now();
        // The biome ids present, as a bitset: ascending like a sorted set. The
        // registry's ordinary ids fit in the stack array; retain a spill only
        // for unusually large modded registries.
        let mut seen = [0u64; 128];
        let mut seen_spill = Vec::new();
        // Build the neighbours no other thread is building first, then wait
        // for the rest (each is built once, by whichever thread gets it).
        let around =
            |i: i32| ChunkPos::new(pos.x.wrapping_add(i % 3 - 1), pos.z.wrapping_add(i / 3 - 1));
        let mut ready: [Option<Arc<BiomeChunk<BiomeId>>>; 9] = Default::default();
        for (i, slot) in ready.iter_mut().enumerate() {
            *slot = self.biome_chunk_or_busy(worker, around(i as i32), false)?;
        }
        let mut neighbors_opt: [Option<Arc<BiomeChunk<BiomeId>>>; 9] = Default::default();
        for (i, slot) in ready.iter_mut().enumerate() {
            let mut chunk = match slot.take() {
                Some(chunk) => chunk,
                None => self.biome_chunk(worker, around(i as i32))?,
            };
            if i == 4
                && let Some(upgrade) = &upgrade
            {
                chunk = Arc::new(
                    upgrading_biomes(
                        &upgrade.saved_biomes,
                        &chunk,
                        self.settings.level_min_y,
                        &data.biome_names,
                    )
                    .map_err(stage("biomes"))?,
                );
            }
            let mut last = None;
            for &id in chunk.distinct_sections().iter().flatten() {
                if last == Some(id) {
                    continue;
                }
                last = Some(id);
                let word = id.0 as usize / 64;
                if let Some(bits) = seen.get_mut(word) {
                    *bits |= 1 << (id.0 % 64);
                } else {
                    let spill_word = word - seen.len();
                    if seen_spill.len() <= spill_word {
                        seen_spill.resize(spill_word + 1, 0);
                    }
                    seen_spill[spill_word] |= 1 << (id.0 % 64);
                }
            }
            neighbors_opt[i] = Some(chunk);
        }
        let possible_ids_spill: Vec<u64>;
        let possible_ids: &[u64] = if seen_spill.is_empty() {
            &seen
        } else {
            possible_ids_spill = seen.iter().copied().chain(seen_spill).collect();
            &possible_ids_spill
        };
        let neighbors = neighbors_opt.map(Option::unwrap);
        let center = Arc::clone(&neighbors[4]);
        let biomes = SurfaceBiomeRegion::new(pos, neighbors, self.zoom).map_err(stage("biomes"))?;
        let baked_biomes = bake_biome_columns(
            pos,
            self.settings.level_min_y,
            self.settings.level_height,
            obfuscate_seed(self.seed),
            |[x, z], bottom, count, out| match biomes.chunk(ChunkPos::new(x >> 2, z >> 2)) {
                Some(chunk) => chunk.extend_column([x, z], bottom, count, out),
                None => out.extend((0..count).map(|_| BiomeId(0))),
            },
        )
        .map_err(stage("biomes"))?;
        let baked_biomes = Arc::new(baked_biomes);
        worker.timings.biomes += lap(&mut clock);
        let mut chunk = TerrainChunk::new(
            pos,
            self.settings.level_min_y,
            self.settings.level_height,
            data.registry(),
            data.states.clone(),
        )
        .map_err(stage("noise"))?;
        let upgrading = upgrade.is_some();
        chunk.set_below_zero_retrogen(upgrade.map(|upgrade| upgrade.retrogen));
        chunk.update_retro_gen_status(PreLightChunkStage::Biomes.status());
        chunk.set_generation_stage(PreLightChunkStage::Biomes);
        let (references, own_starts, across) = match &self.structures {
            Some(structures)
                if self
                    .mod_terrain
                    .as_ref()
                    .is_none_or(|terrain| terrain.stages_at(pos).structures) =>
            {
                let alias = worker.alias.clone();
                let mut queries = StructureQueries {
                    pipeline: self,
                    worker,
                    valid: BTreeSet::new(),
                };
                // Across an aliased edge, the starts reaching an alias of this chunk shape its
                // terrain too, moved back by the alias's offset (they are placed there as well).
                let mut across = Vec::new();
                alias.aliases_near(pos.x, pos.z, 8, |(x, z)| {
                    let starts = structures.references(&mut queries, ChunkPos::new(x, z));
                    if !starts.is_empty() {
                        across.push((starts, [(x - pos.x) * 16, (z - pos.z) * 16]));
                    }
                });
                (
                    structures.references(&mut queries, pos),
                    structures.starts_at(&mut queries, pos),
                    across,
                )
            }
            _ => (Vec::new(), Starts::default(), Vec::new()),
        };
        // `FlatLevelSource.buildTerrain`: the layers, and nothing else (no noise, surface or carvers).
        // A saved chunk replaces every block: nothing is filled, carved or surfaced under it.
        // A mod's terrain stages run as they always did.
        let unfilled = unfilled && self.mod_terrain.is_none();
        if self.flat.is_some() || unfilled {
            if let Some(flat) = self.flat.as_ref().filter(|_| !unfilled) {
                for (i, &state) in flat.states.iter().enumerate() {
                    let y = flat.min_y + i as i32;
                    if y >= self.settings.level_min_y + self.settings.level_height {
                        break;
                    }
                    if flat.null[i] || data.states.get(state).is_air() {
                        continue;
                    }
                    for z in 0..16 {
                        for x in 0..16 {
                            chunk
                                .set_block_raw(
                                    pos.x.wrapping_shl(4) + x,
                                    y,
                                    pos.z.wrapping_shl(4) + z,
                                    state,
                                )
                                .map_err(stage("flat"))?;
                        }
                    }
                }
                // As for the noise fill below: vanilla's terrain post-step
                // (ChunkStatusTasks.buildTerrain) primes the final maps and copies
                // WORLD_SURFACE/OCEAN_FLOOR onto the `*_WG` ones, freezing them over the
                // finished layers for decoration.
            }
            chunk
                .prime_heightmaps(&[
                    HeightmapType::MotionBlocking,
                    HeightmapType::MotionBlockingNoLeaves,
                    HeightmapType::OceanFloor,
                    HeightmapType::WorldSurface,
                    HeightmapType::OceanFloorWg,
                    HeightmapType::WorldSurfaceWg,
                ])
                .map_err(stage("heightmaps"))?;
            chunk.update_retro_gen_status(PreLightChunkStage::Terrain.status());
            chunk.set_generation_stage(PreLightChunkStage::Terrain);
            return Ok(ProtoChunk {
                terrain: chunk,
                biomes: center,
                baked_biomes,
                biomes_replaced: false,
                data: data.clone(),
                decorated: false,
                block_entities: Vec::new(),
                structure_starts: references,
                own_starts,
                across_references: Vec::new(),
                entities: Vec::new(),
                saved_root: Default::default(),
                full: false,
            });
        }
        let volume = DensityVolume::new(
            [16, height, 16],
            [pos.x.wrapping_shl(4), min, pos.z.wrapping_shl(4)],
            [1; 3],
        )
        .map_err(stage("noise"))?;
        let blender = self.blender_at(pos);
        let beard = self
            .structures
            .as_ref()
            .and_then(|s| s.beardifier(&references, &across, pos));
        // Keep external callbacks lazy. Only this level's compiled functions matter.
        let plain_density =
            !self.external_density && self.mod_terrain.is_none() && self.coordinate_map.is_none();
        // World fields belong to this chunk.
        let shares_surfaces = !upgrading && beard.is_none() && blender.is_empty() && plain_density;
        if beard.is_some() || !blender.is_empty() {
            let mut fields = horizon_core::density::WorldFields::default();
            if let Some(beard) = beard {
                fields = fields.with_field(
                    horizon_core::density::WorldField::Beardifier,
                    Arc::new(beard),
                );
            }
            if !blender.is_empty() {
                let buffer = Arc::new(blender.output_buffer(volume));
                for (field, offset) in [
                    (horizon_core::density::WorldField::BlendAlpha, false),
                    (horizon_core::density::WorldField::BlendOffset, true),
                ] {
                    fields = fields.with_field(
                        field,
                        Arc::new(super::super::blending::BlendFieldSampler {
                            buffer: buffer.clone(),
                            offset,
                        }),
                    );
                }
                fields = fields.with_blender(blender.clone());
            }
            *context = std::mem::take(context).with_world_fields(fields);
        }
        worker.timings.structures += lap(&mut clock);
        worker.timings.noise += lap(&mut clock);
        let mut aquifer: Box<dyn TerrainAquifer> = match &self.aquifer {
            Some(samplers) => Box::new(
                NoiseBasedAquifer::sharing(
                    AquiferSamplers::new(samplers.clone()),
                    self.picker,
                    self.root
                        .from_hash_of("minecraft:aquifer")
                        .fork_positional(),
                    RegistryAquiferBlockStates::new(data.registry()).map_err(stage("aquifer"))?,
                    volume,
                    context,
                    shares_surfaces.then(|| self.surface_levels.clone()),
                )
                .map_err(stage("aquifer"))?
                .for_terrain(plain_density),
            ),
            None => Box::new(DisabledAquifer::new(
                self.picker,
                data.registry.default_state("minecraft:air").unwrap(),
            )),
        };
        worker.timings.noise += lap(&mut clock);
        // The density cells this fill needs are mostly in the climate volumes
        // of this chunk and its +X/+Z neighbours, sampled for their biomes.
        let mut lattice = Vec::new();
        for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            if let Some(samples) = self
                .lattice_cache
                .get(&(pos.x.wrapping_add(dx), pos.z.wrapping_add(dz)))
            {
                lattice.extend(samples.iter().cloned());
            }
        }
        context.set_lattice(lattice);
        let mut block_entities = Vec::new();
        let generation = self.generation();
        // Carvers reach the top of an upgrade's height, which bounds them.
        let carving = if upgrading {
            WorldGenerationContext::new(min, height, self.settings.sea_level)
        } else {
            generation
        };
        // The surface rule, compiled by this worker's first chunk.
        let mut shared = worker
            .surface_rule
            .take()
            .and_then(|cache| cache.downcast::<CompiledSurfaceRule<R>>().ok())
            .map(|cache| *cache);
        let stages = self
            .mod_terrain
            .as_ref()
            .map(|terrain| terrain.stages_at(pos));
        let mod_owned = self
            .mod_terrain
            .as_ref()
            .is_some_and(|terrain| terrain.owns(pos));
        if !mod_owned && !self.identity_end_surface(pos) {
            // Vanilla 26.4 `buildTerrain`: the carving mask is generated
            // before `ChunkTerrainBuilder.fillChunk`'s fused per-column
            // fill, surface and carving. A mod's own terrain (and the End
            // identity shortcut) keeps the separate stages below.
            worker.timings.noise += lap(&mut clock);
            let mask = carving_mask(pos, carving, upgrading, |origin| {
                self.carver_paths(worker, origin)
            })
            .map_err(stage("carvers"))?;
            worker.timings.carvers += lap(&mut clock);
            worker
                .uniform_biomes
                .reset(pos, self.settings.level_min_y, self.settings.level_height);
            let water_block = data
                .registry
                .default_state("minecraft:water")
                .ok_or_else(|| stage("surface")("missing minecraft:water"))?;
            // The sky bound holds without world fields and in unmapped columns.
            let rows = match (self.router.sky(), aquifer.air_above_y()) {
                (Some((bound, cell)), Some(limit))
                    if shares_surfaces && self.coordinate_map.is_none() =>
                {
                    context
                        .rows_below_sky(bound, cell, volume, limit)
                        .map_err(stage("noise"))?
                }
                _ => height as usize,
            };
            build_terrain_fused(
                &mut chunk,
                &self.rule,
                &mut shared,
                FusedTerrainInputs::<R, _> {
                    generation,
                    noise_volume: volume,
                    root: self.root.clone(),
                    surface: SurfaceQueries {
                        pipeline: self,
                        temperatures: &mut worker.temperatures,
                        biome: Biomes::Region(&biomes),
                        uniform_biomes: Some(&mut worker.uniform_biomes),
                        grid: Some(&mut SurfaceGrid::new(&self.surface, pos)),
                        possible_ids: Some(possible_ids),
                    },
                    preliminary_surface: self.preliminary.clone(),
                    density_context: context,
                    rows,
                },
                &self.extensions,
                water_block,
                self.router.get(RouterField::FinalDensity).as_ref(),
                aquifer.as_mut(),
                &mask,
                &data.carving_blocks,
                |[x, y, z]| blender.carving_filter(x, y, z).unwrap_or(true),
            )
            .map_err(stage("noise"))?;
            context.clear_lattice();
            worker.timings.noise += lap(&mut clock);
        } else {
            let filled = self
                .try_fill_mod_terrain(pos, &mut chunk, &mut block_entities, [min, height], &center)
                .unwrap_or_else(|| {
                    fill_noise(
                        &mut chunk,
                        volume,
                        self.router.get(RouterField::FinalDensity).as_ref(),
                        context,
                        aquifer.as_mut(),
                        self.settings.default_block,
                    )
                });
            context.clear_lattice();
            filled.map_err(stage("noise"))?;
            worker.timings.noise += lap(&mut clock);
            if stages.is_none_or(|stages| stages.surface) && !self.identity_end_surface(pos) {
                worker.uniform_biomes.reset(
                    pos,
                    self.settings.level_min_y,
                    self.settings.level_height,
                );
                build_surface_shared(
                    &mut chunk,
                    &self.rule,
                    &mut shared,
                    SurfaceInputs::<R, _> {
                        generation,
                        noise_volume: volume,
                        root: self.root.clone(),
                        surface: SurfaceQueries {
                            pipeline: self,
                            temperatures: &mut worker.temperatures,
                            biome: Biomes::Region(&biomes),
                            uniform_biomes: Some(&mut worker.uniform_biomes),
                            grid: Some(&mut SurfaceGrid::new(&self.surface, pos)),
                            possible_ids: Some(possible_ids),
                        },
                        preliminary_surface: self.preliminary.clone(),
                        density_context: context,
                        write_min_y: min,
                        write_max_y: min + height - 1,
                    },
                    &self.extensions,
                )
                .map_err(stage("surface"))?;
            }
            worker.timings.surface += lap(&mut clock);
            let carves = stages.is_none_or(|stages| stages.carvers);
            let mask = carving_mask(pos, carving, upgrading, |origin| {
                if !carves {
                    return Ok(None);
                }
                self.carver_paths(worker, origin)
            })
            .map_err(stage("carvers"))?;
            worker.timings.carvers += lap(&mut clock);
            if !mask.is_empty() {
                let mut resolver = self.source.resolver(
                    &self.climate,
                    self.router.get(RouterField::Erosion).as_ref(),
                );
                let mut biome_context = SamplerContext::default();
                apply_carving_mask_shared(
                    &mut chunk,
                    &mask,
                    &self.rule,
                    &mut shared,
                    TopMaterialInputs::<R, _> {
                        generation,
                        root: self.root.clone(),
                        surface: SurfaceQueries {
                            pipeline: self,
                            temperatures: &mut worker.temperatures,
                            biome: Biomes::Resolver(&mut resolver, &mut biome_context),
                            uniform_biomes: None,
                            grid: None,
                            possible_ids: None,
                        },
                        preliminary_surface: self.preliminary.clone(),
                        density_context: context,
                    },
                    aquifer.as_mut(),
                    &data.carving_blocks,
                    |[x, y, z]| blender.carving_filter(x, y, z).unwrap_or(true),
                )
                .map_err(stage("carvers"))?;
            }
        }
        worker.surface_rule = shared.map(|rule| Box::new(rule) as Box<dyn Any + Send>);
        worker.timings.carvers += lap(&mut clock);
        // Vanilla's terrain post-step (ChunkStatusTasks.buildTerrain) primes the
        // final heightmaps and copies WORLD_SURFACE/OCEAN_FLOOR onto their `*_WG`
        // counterparts, freezing the WG maps over the finished terrain for
        // decoration. Priming them here, over the terrain as assembled, is that copy.
        chunk
            .prime_heightmaps(&[
                HeightmapType::MotionBlocking,
                HeightmapType::MotionBlockingNoLeaves,
                HeightmapType::OceanFloor,
                HeightmapType::WorldSurface,
                HeightmapType::OceanFloorWg,
                HeightmapType::WorldSurfaceWg,
            ])
            .map_err(stage("heightmaps"))?;
        chunk.update_retro_gen_status(PreLightChunkStage::Terrain.status());
        chunk.set_generation_stage(PreLightChunkStage::Terrain);
        Ok(ProtoChunk {
            terrain: chunk,
            biomes: center,
            baked_biomes,
            biomes_replaced: false,
            data: data.clone(),
            decorated: false,
            block_entities,
            structure_starts: references,
            own_starts,
            across_references: Vec::new(),
            entities: Vec::new(),
            saved_root: Default::default(),
            full: false,
        })
    }
}

impl<R: RandomSource> Pipeline<R>
where
    R::Positional: Clone + Send + Sync,
{
    /// Whether generation lays snow on top of a far sample, but for what the block there is:
    /// `Biome.shouldSnow`, in a biome that has the feature asking it.
    pub(super) fn snows_on(
        &self,
        worker: &mut WorkerState,
        sample: &SurfaceSample,
        x: i32,
        z: i32,
    ) -> bool {
        sample.water.is_none()
            && self.data.freezes_top(sample.biome)
            && worker.temperatures[sample.biome.0 as usize]
                .precipitation_at(BlockPos::new(x, sample.height, z), self.settings.sea_level)
                == Precipitation::Snow
    }
    /// WorldGenRegion's level random, positioned at the center chunk.
    pub(super) fn region_random_at(&self, center: ChunkPos) -> R {
        self.root
            .from_hash_of("minecraft:worldgen_region_random")
            .fork_positional()
            .at(BlockPos::new(
                center.x.wrapping_shl(4),
                0,
                center.z.wrapping_shl(4),
            ))
    }
    /// The Y range `getBaseColumn` answers for: the noise's, or a superflat world's whole level
    /// (its layers are not bound by any noise settings).
    pub(super) fn column_range(&self) -> (i32, i32) {
        if self.flat.is_some() {
            (self.settings.level_min_y, self.settings.level_height)
        } else {
            (self.settings.noise_min_y, self.settings.noise_height)
        }
    }
    /// `NoiseBasedChunkGenerator.getBaseHeight`: the first free Y above the noise column
    /// (with aquifers, without terrain adaptation) for a heightmap type. A column with no
    /// block that counts answers the level's minimum Y (`heightAccessor.getMinY()`), not the
    /// noise's: a data pack's noise may start above its dimension's floor.
    ///
    /// `FlatLevelSource.getBaseHeight` starts its scan at layer index
    /// `min(layers.size() - 1, getMaxY())`: the level's top Y read as an index, so in a level
    /// with a negative minimum Y the layers above `min_y + max_y` are never read (Y 256 at
    /// most in the Overworld). `getBaseColumn` reads them all.
    pub(super) fn base_height(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        kind: HeightmapType,
    ) -> i32 {
        let (min, height) = self.column_range();
        let top = match &self.flat {
            Some(_) => min.saturating_add(min.saturating_add(height - 1)),
            None => i32::MAX,
        };
        let mut found = self.settings.level_min_y;
        self.noise_column(worker, x, z, &mut |y, state| {
            if y <= top && kind.is_opaque(self.data.states.get(state)) {
                found = y + 1;
                return true;
            }
            false
        });
        found
    }
    /// ChunkGenerator.getBaseColumn: opacity of each noise-column state for
    /// a heightmap type, indexed from the minimum Y.
    pub(super) fn base_column(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        kind: HeightmapType,
    ) -> Vec<bool> {
        self.base_columns_by(worker, x, z, 1, &|_| kind)
            .pop()
            .unwrap_or_default()
    }
    /// One noise-column pass, as opacities for each heightmap kind.
    pub(super) fn base_columns_by(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        count: usize,
        kind: &dyn Fn(usize) -> HeightmapType,
    ) -> Vec<Vec<bool>> {
        let (min, height) = self.column_range();
        let mut columns = vec![vec![false; height as usize]; count];
        self.noise_column(worker, x, z, &mut |y, state| {
            let state = self.data.states.get(state);
            for (index, column) in columns.iter_mut().enumerate() {
                column[(y - min) as usize] = kind(index).is_opaque(state);
            }
            false
        });
        columns
    }
    /// ChunkGenerator.getBaseColumn's blocks, by what structures test
    /// (BlockState.isSolid is blocksMotion for the noise's blocks, which
    /// are never cobwebs or bamboo saplings).
    pub(super) fn noise_blocks_into(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        column: &mut dyn super::super::structure::start::NoiseColumnTarget,
    ) {
        use super::super::structure::start::NoiseBlock;
        let (min, height) = self.column_range();
        column.resize(min, height as usize);
        let registry = self.data.registry();
        self.noise_column(worker, x, z, &mut |y, state| {
            let props = self.data.states.get(state);
            let block = if props.is_air() {
                NoiseBlock::Air
            } else {
                match registry.state(state).map(|s| s.name.as_str()) {
                    Some("minecraft:water") => NoiseBlock::Water,
                    Some("minecraft:lava") => NoiseBlock::Lava,
                    _ if props.blocks_motion_in_heightmap() => NoiseBlock::Solid,
                    _ => NoiseBlock::Other,
                }
            };
            column.set((y - min) as usize, block);
            false
        });
    }
    /// iterateNoiseColumn from the top down until `visit` returns true.
    pub(super) fn noise_column(
        &self,
        worker: &mut WorkerState,
        x: i32,
        z: i32,
        visit: &mut dyn FnMut(i32, BlockStateId) -> bool,
    ) {
        // `FlatLevelSource.getBaseHeight` and `getBaseColumn`: the layers, and air above them.
        if let Some(flat) = &self.flat {
            let air = self.data.registry.default_state("minecraft:air");
            let top = self.settings.level_min_y + self.settings.level_height;
            for y in (self.settings.level_min_y..top).rev() {
                let i = (y - flat.min_y) as usize;
                let state = match flat.states.get(i) {
                    Some(&state) if !flat.null[i] => state,
                    _ => match air {
                        Some(air) => air,
                        None => return,
                    },
                };
                if visit(y, state) {
                    return;
                }
            }
            return;
        }
        let (min, height) = (self.settings.noise_min_y, self.settings.noise_height);
        let Ok(volume) = DensityVolume::new([1, height, 1], [x, min, z], [1; 3]) else {
            return;
        };
        let context = &mut worker.column_context;
        context.reset();
        let mut aquifer: Box<dyn TerrainAquifer> = match &self.aquifer {
            Some(samplers) => match RegistryAquiferBlockStates::new(self.data.registry())
                .ok()
                .and_then(|blocks| {
                    NoiseBasedAquifer::new(
                        AquiferSamplers::new(samplers.clone()),
                        self.picker,
                        self.root
                            .from_hash_of("minecraft:aquifer")
                            .fork_positional(),
                        blocks,
                        volume,
                        context,
                    )
                    .ok()
                }) {
                Some(aquifer) => Box::new(aquifer),
                None => {
                    context.reset();
                    return;
                }
            },
            None => Box::new(DisabledAquifer::new(
                self.picker,
                self.data.registry.default_state("minecraft:air").unwrap(),
            )),
        };
        let density = &mut worker.column_density;
        density.clear();
        density.resize(height as usize, 0.0);
        if self
            .router
            .get(RouterField::FinalDensity)
            .sample_volume(context, density, volume)
            .is_ok()
        {
            for y in (0..height).rev() {
                let state = aquifer
                    .compute_substance(context, [x, min + y, z], f64::from(density[y as usize]))
                    .ok()
                    .flatten()
                    .unwrap_or(self.settings.default_block);
                if visit(min + y, state) {
                    break;
                }
            }
        }
        context.reset();
    }
}

pub(super) fn lap(clock: &mut std::time::Instant) -> std::time::Duration {
    let now = std::time::Instant::now();
    let elapsed = now - *clock;
    *clock = now;
    elapsed
}
