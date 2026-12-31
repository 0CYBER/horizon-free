use super::*;

fn legacy(pieces: Vec<impl LegacyPiece + 'static>) -> Vec<Piece> {
    pieces
        .into_iter()
        .map(|p| Piece::Legacy(Box::new(p)))
        .collect()
}
/// Structure.onTopOfChunkCenter: the start position, or None when no valid
/// biome can exist in the chunk-center column.
fn top_of_chunk_center(
    context: &mut impl StartContext,
    chunk: ChunkPos,
    kind: HeightmapType,
) -> Option<[i32; 3]> {
    let (x, z) = (chunk.x * 16 + 8, chunk.z * 16 + 8);
    let (min, max) = (context.min_y(), context.max_y());
    if !context.column_has_valid_biome(x, z, min - 1, max) {
        return None;
    }
    Some([x, context.base_height(x, z, kind) - 1, z])
}
fn first_occupied(context: &mut impl StartContext, x: i32, z: i32) -> i32 {
    context.base_height(x, z, HeightmapType::WorldSurfaceWg) - 1
}
fn corner_heights(context: &mut impl StartContext, x: i32, sx: i32, z: i32, sz: i32) -> [i32; 4] {
    [
        first_occupied(context, x, z),
        first_occupied(context, x, z + sz),
        first_occupied(context, x + sx, z),
        first_occupied(context, x + sx, z + sz),
    ]
}

/// ChunkGenerator.createStructures for one chunk: the starts it owns.
pub fn create_starts(
    registry: &StructureRegistry,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    context: &mut impl StartContext,
    possible_sets: &[usize],
    rings: &Rings,
    chunk: ChunkPos,
) -> Vec<StructureStart> {
    create_starts_with_saved(
        registry,
        resources,
        bindings,
        context,
        possible_sets,
        rings,
        chunk,
        Vec::new(),
        Some,
    )
}
/// Saved starts replace generation of their placement set; all other sets retain their
/// usual placement checks, weighted choices and generation fallback. Each newly generated start
/// passes through `new_start` (a chunk shaper's trim) before it joins the list; saved starts
/// never do, wherever they fall in the set order.
pub(crate) fn create_starts_with_saved(
    registry: &StructureRegistry,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    context: &mut impl StartContext,
    possible_sets: &[usize],
    rings: &Rings,
    chunk: ChunkPos,
    mut saved: Vec<StructureStart>,
    new_start: impl Fn(StructureStart) -> Option<StructureStart>,
) -> Vec<StructureStart> {
    let world_seed = context.seed();
    let mut starts = Vec::new();
    for &set_index in possible_sets {
        let set = &registry.sets[set_index];
        let before = starts.len();
        while let Some(i) = saved
            .iter()
            .position(|start| set.structures.iter().any(|(s, _)| *s == start.structure))
        {
            starts.push(saved.remove(i));
        }
        if starts.len() != before {
            continue;
        }
        if !registry.is_structure_chunk(set, world_seed, chunk.x, chunk.z, rings) {
            continue;
        }
        // Part of the set's placement in YUNG's mods; checked here, where the
        // biome source is at hand, so another set's exclusion zone naming
        // this one does not see it.
        if set
            .avoid_biomes
            .as_ref()
            .is_some_and(|a| a.near(chunk, |q| context.noise_biome(q)))
        {
            continue;
        }
        let seed = registry.placement_seed(set, world_seed, chunk);
        if set.structures.len() == 1 {
            if let Some(start) = try_generate(
                registry,
                resources,
                bindings,
                context,
                set.structures[0].0,
                chunk,
                Some(seed),
            ) {
                starts.extend(new_start(start));
            }
            continue;
        }
        let mut options = set.structures.clone();
        let mut random = WorldgenRandom::new(LegacyRandom::new(0));
        random.set_large_feature_seed(seed, chunk.x, chunk.z);
        while !options.is_empty() {
            let Some(index) = pick_structure(&options, &mut random) else {
                break;
            };
            let selected = options[index];
            if let Some(start) = try_generate(
                registry,
                resources,
                bindings,
                context,
                selected.0,
                chunk,
                Some(seed),
            ) {
                starts.extend(new_start(start));
                break;
            }
            options.remove(index);
        }
    }
    starts.extend(saved);
    starts
}
/// `starts` with the pieces `keeps` refuses left out (`ChunkShaper::keeps_piece`), and without
/// the starts whose first piece it refuses; a trimmed start's box is its kept pieces'. A legacy
/// piece settles its height when it is placed (a shipwreck on the sea floor, a swamp hut on the
/// ground), so it is asked about at every height a level can have (`DimensionType`'s -2032 to
/// 2031): one it keeps is kept wherever it lands.
pub(crate) fn trim_starts(
    registry: &StructureRegistry,
    starts: Vec<StructureStart>,
    keeps: &dyn Fn(&BoundingBox) -> bool,
) -> Vec<StructureStart> {
    starts
        .into_iter()
        .filter_map(|start| {
            let kept = |piece: &Piece| {
                let mut b = piece.bounding_box();
                if let Piece::Legacy(_) = piece {
                    (b.min[1], b.max[1]) = (-2032, 2031);
                }
                keeps(&b)
            };
            if start.pieces.iter().all(kept) {
                return Some(start);
            }
            if !start.pieces.first().is_some_and(kept) {
                return None;
            }
            let StructureStart {
                structure,
                chunk,
                references,
                pieces,
                ..
            } = start;
            let pieces: Vec<Piece> = pieces.into_iter().filter(kept).collect();
            let mut trimmed =
                StructureStart::new(structure, &registry.structures[structure], chunk, pieces);
            trimmed.references = references;
            Some(trimmed)
        })
        .collect()
}
// StructureSet uses a list of positive-int entries, not WeightedList: vanilla
// does not reject oversized totals in its codec. Keep vanilla's int draw below
// the limit; above it use one unsigned nextLong modulo the i64 total, just as
// the other wide structure selectors do.
pub(super) fn pick_structure(
    options: &[(usize, i32)],
    random: &mut impl RandomSource,
) -> Option<usize> {
    let total: i64 = options.iter().map(|o| i64::from(o.1)).sum();
    let mut choice = crate::worldgen::weighted::draw(total, random)?;
    options.iter().position(|option| {
        choice -= i64::from(option.1);
        choice < 0
    })
}

/// `Structure.generate` of one structure for one chunk: what the chunk's
/// structure set would build there, or, for `/place structure`, the start this
/// structure builds in any chunk (the set's placement is not consulted, and
/// a missing placement seed means vanilla's `biome -> true` predicate there).
pub(crate) fn try_generate(
    registry: &StructureRegistry,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    context: &mut impl StartContext,
    structure: usize,
    chunk: ChunkPos,
    placement_seed: Option<i64>,
) -> Option<StructureStart> {
    match generate(
        registry,
        resources,
        bindings,
        context,
        structure,
        chunk,
        placement_seed,
        false,
    )? {
        Generated::Start(start) => Some(start),
        Generated::Stub => None,
    }
}
/// `StructureCheck.canCreateStructure`: whether `structure` may start in `chunk`, by
/// `Structure.findValidGenerationPoint` alone. A jigsaw's start piece is placed and its biome
/// checked; its children are not laid out. Other structures answer true: their starts are
/// cheap to build. False only where [`try_generate`] can't start it, so a search may skip
/// the chunk's full starts then (#8669).
pub(crate) fn may_start(
    registry: &StructureRegistry,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    context: &mut impl StartContext,
    structure: usize,
    chunk: ChunkPos,
    seed: i64,
) -> bool {
    generate(
        registry,
        resources,
        bindings,
        context,
        structure,
        chunk,
        Some(seed),
        true,
    )
    .is_some()
}

impl<'a> JigsawGeneration<'a> {
    pub fn new(
        resources: &'a StructureResources,
        bindings: &'a FeatureBlockBindings,
        pools: &'a Pools,
        biomes: Option<&'a BTreeSet<BiomeId>>,
        terrain: TerrainAdjustment,
        output: &'a mut JigsawOutput,
    ) -> Self {
        Self {
            resources,
            bindings,
            pools,
            biomes,
            terrain,
            output,
        }
    }

    pub fn pool(&self, name: &str) -> Option<Arc<super::super::jigsaw::Pool>> {
        self.pools.get(name, self.resources, self.bindings)
    }

    pub fn add_element(
        &mut self,
        data: horizon_core::nbt::Compound,
        position: [i32; 3],
        rotation: super::super::Rotation,
        waterlogging: bool,
    ) -> Option<BoundingBox> {
        if !valid_pool_origin(position) {
            return None;
        }
        let piece = PoolPiece::from_element(
            data,
            position,
            rotation,
            waterlogging,
            self.resources,
            self.bindings,
        )
        .ok()?;
        let bounds = piece.bounding_box;
        self.output.pieces.push(piece.into());
        Some(bounds)
    }

    /// The standard `JigsawPlacement.addPieces` path for registered structures.
    pub fn assemble(
        &mut self,
        config: &JigsawConfig<'_>,
        context: &mut dyn StartContext,
        random: &mut WorldgenRandom<LegacyRandom>,
        position: [i32; 3],
    ) -> Option<[i32; 3]> {
        if !valid_pool_origin(position)
            || !jigsaw_in_range(
                Some(i64::from(config.max_depth)),
                config.max_distance.map(i64::from),
                self.terrain,
            )
            || config.padding.iter().any(|&v| !(0..=4064).contains(&v))
        {
            return None;
        }
        self.layout(
            super::super::jigsaw::Draws::Vanilla,
            config,
            context,
            random,
            position,
            false,
        )
    }

    /// `Structure.findValidGenerationPoint` checks the stub's biome after
    /// start selection and before `GenerationStub` consumes any child draws.
    fn layout(
        &mut self,
        draws: super::super::jigsaw::Draws,
        config: &JigsawConfig<'_>,
        context: &mut dyn StartContext,
        random: &mut WorldgenRandom<LegacyRandom>,
        position: [i32; 3],
        stub_only: bool,
    ) -> Option<[i32; 3]> {
        let placed = place_start(
            draws,
            config,
            context,
            self.pools,
            self.resources,
            self.bindings,
            random,
            position,
        )?;
        let position = placed.position;
        if let Some(biomes) = self.biomes
            && !biomes.contains(&context.noise_biome(position.map(|v| v >> 2)))
        {
            return None;
        }
        self.output.checked = Some(position);
        if stub_only {
            return Some(position);
        }
        // GenerationStub adds even the center only inside the maxDepth > 0 branch.
        if config.max_depth <= 0 {
            return None;
        }
        let (_, pieces) = lay_out_children(
            draws,
            placed,
            config,
            context,
            self.pools,
            self.resources,
            self.bindings,
            random,
        );
        self.output
            .pieces
            .extend(pieces.into_iter().map(Piece::from));
        Some(position)
    }
}

fn valid_pool_origin([x, y, z]: [i32; 3]) -> bool {
    x.unsigned_abs() <= 30_000_000 && z.unsigned_abs() <= 30_000_000 && (-2032..=2031).contains(&y)
}

/// What [`generate`] made: the start, or with `stub_only` only that it may start.
enum Generated {
    Start(StructureStart),
    Stub,
}
fn generate(
    registry: &StructureRegistry,
    resources: &StructureResources,
    bindings: &FeatureBlockBindings,
    context: &mut impl StartContext,
    structure: usize,
    chunk: ChunkPos,
    placement_seed: Option<i64>,
    stub_only: bool,
) -> Option<Generated> {
    let def = &registry.structures[structure];
    let vanilla_jigsaw =
        matches!(&def.kind, StructureKind::Jigsaw(jigsaw) if jigsaw.piece_limited.is_none());
    if stub_only && !vanilla_jigsaw {
        return Some(Generated::Stub);
    }
    let any_biome = placement_seed.is_none();
    context.set_valid_biomes((!any_biome).then_some(&def.biomes));
    let seed = placement_seed.unwrap_or_else(|| context.seed());
    let mut random = WorldgenRandom::new(LegacyRandom::new(0));
    random.set_large_feature_seed(seed, chunk.x, chunk.z);
    let mut output = JigsawOutput::default();
    let mut generation = JigsawGeneration::new(
        resources,
        bindings,
        &registry.pools,
        (!any_biome).then_some(&def.biomes),
        def.terrain,
        &mut output,
    );
    let (position, pieces) = match &def.kind {
        StructureKind::Jigsaw(jigsaw) => {
            let height = jigsaw
                .start_height
                .sample(&mut random, context.generation())
                .ok()?;
            // A carried mod's own start rules keep the structure's biome set:
            // they read it directly, not through the context's predicate.
            if !jigsaw
                .checks
                .pass(context, &def.biomes, chunk, height, jigsaw.project_to)
            {
                return None;
            }
            let start = [chunk.x * 16, height, chunk.z * 16];
            let aliases = resolve_aliases(&jigsaw.aliases, start, seed);
            let config = JigsawConfig {
                start_pool: &jigsaw.start_pool,
                start_jigsaw: jigsaw.start_jigsaw.as_deref(),
                max_depth: jigsaw.max_depth,
                use_expansion_hack: jigsaw.use_expansion_hack,
                project_to: jigsaw.project_to,
                max_distance: jigsaw.max_distance,
                aliases: &aliases,
                padding: jigsaw.padding,
                waterlogging: jigsaw.waterlogging,
            };
            if let Some(limits) = &jigsaw.piece_limited {
                let (position, pieces) = super::super::piece_limited::assemble(
                    &config,
                    limits,
                    context,
                    &registry.pools,
                    resources,
                    bindings,
                    chunk,
                    start,
                )?;
                (position, pieces.into_iter().map(Piece::from).collect())
            } else {
                let position = generation.layout(
                    jigsaw.draws,
                    &config,
                    context,
                    &mut random,
                    start,
                    stub_only,
                )?;
                if stub_only {
                    return Some(Generated::Stub);
                }
                (position, output.pieces)
            }
        }
        StructureKind::BuriedTreasure => {
            let stub = top_of_chunk_center(context, chunk, HeightmapType::OceanFloorWg)?;
            let piece = super::super::simple::BuriedTreasurePiece {
                position: [chunk.x * 16 + 9, 90, chunk.z * 16 + 9],
                found: std::sync::Mutex::new(None),
            };
            (stub, legacy(vec![piece]))
        }
        StructureKind::Igloo => {
            let stub = top_of_chunk_center(context, chunk, HeightmapType::WorldSurfaceWg)?;
            let rotation = super::super::Rotation::random(&mut random);
            let pieces = super::super::simple::igloo_pieces(
                resources,
                [chunk.x * 16, 90, chunk.z * 16],
                rotation,
                &mut random,
            )?;
            (stub, legacy(pieces))
        }
        StructureKind::SwampHut => {
            let stub = top_of_chunk_center(context, chunk, HeightmapType::WorldSurfaceWg)?;
            let piece =
                super::super::simple::SwampHutPiece::new(&mut random, chunk.x * 16, chunk.z * 16);
            (stub, legacy(vec![piece]))
        }
        StructureKind::DesertPyramid | StructureKind::JungleTemple => {
            let desert = matches!(def.kind, StructureKind::DesertPyramid);
            let (width, depth) = if desert { (21, 21) } else { (12, 15) };
            let (x, z) = (chunk.x * 16, chunk.z * 16);
            if !context.column_has_valid_biome(x + 8, z + 8, context.min_y() - 1, context.max_y()) {
                return None;
            }
            let lowest = corner_heights(context, x, width, z, depth)
                .into_iter()
                .min()
                .unwrap_or(0);
            if lowest < context.sea_level() {
                return None;
            }
            let stub = [x + 8, first_occupied(context, x + 8, z + 8), z + 8];
            let piece: Box<dyn LegacyPiece> = if desert {
                Box::new(super::super::temple::DesertPyramidPiece::new(
                    &mut random,
                    x,
                    z,
                ))
            } else {
                Box::new(super::super::temple::JungleTemplePiece::new(
                    &mut random,
                    x,
                    z,
                ))
            };
            (stub, vec![Piece::Legacy(piece)])
        }
        StructureKind::Monument(surrounding) => {
            let (x, z) = (chunk.x * 16 + 9, chunk.z * 16 + 9);
            let (y, r) = (context.sea_level(), 29);
            for qz in (z - r) >> 2..=(z + r) >> 2 {
                for qx in (x - r) >> 2..=(x + r) >> 2 {
                    for qy in (y - r) >> 2..=(y + r) >> 2 {
                        if !surrounding.contains(&context.noise_biome([qx, qy, qz])) {
                            return None;
                        }
                    }
                }
            }
            let stub = top_of_chunk_center(context, chunk, HeightmapType::OceanFloorWg)?;
            let direction = super::super::legacy::random_horizontal(&mut random);
            let piece = super::super::monument::MonumentBuilding::new_with_floor_offset(
                &mut random,
                chunk.x * 16 - 29,
                chunk.z * 16 - 29,
                direction,
                context.monument_offset(),
            );
            (stub, legacy(vec![piece]))
        }
        StructureKind::Mansion | StructureKind::EndCity => {
            let (x, z) = (chunk.x * 16 + 7, chunk.z * 16 + 7);
            if !context.column_has_valid_biome(x, z, context.min_y() - 1, context.max_y()) {
                return None;
            }
            let rotation = super::super::Rotation::random(&mut random);
            let (sx, sz) = match rotation {
                super::super::Rotation::None => (5, 5),
                super::super::Rotation::Clockwise90 => (-5, 5),
                super::super::Rotation::Clockwise180 => (-5, -5),
                super::super::Rotation::Counterclockwise90 => (5, -5),
            };
            let y = corner_heights(context, x, sx, z, sz)
                .into_iter()
                .min()
                .unwrap_or(0);
            if y < 60 {
                return None;
            }
            let start = [x, y, z];
            let pieces = if matches!(&def.kind, StructureKind::EndCity) {
                if !any_biome
                    && !def
                        .biomes
                        .contains(&context.noise_biome(start.map(|v| v >> 2)))
                {
                    return None;
                }
                legacy(super::super::end_city::pieces(
                    resources,
                    start,
                    rotation,
                    &mut random,
                )?)
            } else {
                legacy(super::super::mansion::pieces(
                    resources,
                    start,
                    rotation,
                    &mut random,
                )?)
            };
            (start, pieces)
        }
        StructureKind::RuinedPortal(setups) => {
            let (position, piece) = super::super::ruined_portal::start(
                context,
                resources,
                bindings,
                &mut random,
                chunk,
                setups,
            )?;
            (position, legacy(vec![piece]))
        }
        StructureKind::Shipwreck { beached } => {
            let kind = if *beached {
                HeightmapType::WorldSurfaceWg
            } else {
                HeightmapType::OceanFloorWg
            };
            let stub = top_of_chunk_center(context, chunk, kind)?;
            let rotation = super::super::Rotation::random(&mut random);
            let piece = super::super::simple::shipwreck_piece(
                resources,
                [chunk.x * 16, 90, chunk.z * 16],
                rotation,
                &mut random,
                *beached,
            )?;
            if super::super::simple::shipwreck_too_big(&piece.template) {
                let b = piece.bounding_box;
                let [sx, _, sz] = b.span();
                let heights = corner_heights(context, b.min[0], sx, b.min[2], sz);
                let height = if *beached {
                    let min = heights.into_iter().min().unwrap_or(0);
                    min - piece.template.size[1] / 2 - random.next_int_bound(3).unwrap_or(0)
                } else {
                    heights.iter().sum::<i32>() / 4
                };
                *piece.state.lock().unwrap() = Some(height);
            }
            (stub, legacy(vec![piece]))
        }
        StructureKind::OceanRuin {
            warm,
            large,
            cluster,
        } => {
            let stub = top_of_chunk_center(context, chunk, HeightmapType::OceanFloorWg)?;
            let rotation = super::super::Rotation::random(&mut random);
            let config = super::super::ocean_ruin::OceanRuinConfig {
                warm: *warm,
                large_probability: *large,
                cluster_probability: *cluster,
            };
            let pieces = super::super::ocean_ruin::pieces(
                resources,
                bindings,
                [chunk.x * 16, 90, chunk.z * 16],
                rotation,
                &mut random,
                &config,
            )?;
            (stub, legacy(pieces))
        }
        StructureKind::Mineshaft { mesa, blocking } => {
            let (sea, min) = (context.sea_level(), context.generator_min_y());
            let (position, pieces) = super::super::mineshaft::generate(
                &mut random,
                [chunk.x, chunk.z],
                *mesa,
                blocking.clone(),
                sea,
                min,
                &mut |x, z| context.base_height(x, z, HeightmapType::WorldSurfaceWg),
            );
            (position, legacy(pieces))
        }
        StructureKind::Stronghold => {
            let (sea, min) = (context.sea_level(), context.generator_min_y());
            let pieces =
                super::super::stronghold::generate(&mut random, seed, [chunk.x, chunk.z], sea, min);
            ([chunk.x * 16, 0, chunk.z * 16], legacy(pieces))
        }
        StructureKind::Fortress => {
            let pieces = super::super::fortress::generate(&mut random, [chunk.x, chunk.z]);
            ([chunk.x * 16, 64, chunk.z * 16], legacy(pieces))
        }
        StructureKind::NetherFossil(height) => {
            let x = chunk.x * 16 + random.next_int_bound(16).unwrap_or(0);
            let z = chunk.z * 16 + random.next_int_bound(16).unwrap_or(0);
            let sea = context.sea_level();
            let y = height.sample(&mut random, context.generation()).ok()?;
            let columns = context.base_columns(
                x,
                z,
                &[HeightmapType::WorldSurfaceWg, HeightmapType::OceanFloorWg],
            );
            let y = super::super::nether_fossil::find_floor(
                &columns[0],
                &columns[1],
                context.min_y(),
                y,
                sea,
            )?;
            let position = [x, y, z];
            let quart = position.map(|v| v >> 2);
            if !any_biome && !def.biomes.contains(&context.noise_biome(quart)) {
                return None;
            }
            let piece = super::super::nether_fossil::piece(resources, &mut random, position)?;
            (position, legacy(vec![piece]))
        }
        StructureKind::Formations(formations) => {
            let (position, pieces) = super::super::formations::generate(
                formations,
                context,
                &registry.pools,
                resources,
                bindings,
                &mut random,
                chunk,
            )?;
            (position, pieces.into_iter().map(Piece::from).collect())
        }
        StructureKind::Mod(mod_type) => {
            // The type's own start and pieces; the biome check below and the
            // set's spacing stay the game's, as for every other kind.
            let context: &mut dyn StartContext = context;
            let (position, pieces) = mod_type.ty.find_generation_point(
                context,
                generation,
                chunk,
                &mod_type.config,
                &mut random,
            )?;
            output.pieces.extend(pieces.into_iter().map(Piece::Legacy));
            (position, output.pieces)
        }
        StructureKind::Unsupported(_) => return None,
    };
    let quart = position.map(|v| v >> 2);
    if (!any_biome
        && output.checked != Some(position)
        && !def.biomes.contains(&context.noise_biome(quart)))
        || pieces.is_empty()
    {
        return None;
    }
    Some(Generated::Start(StructureStart::new(
        structure, def, chunk, pieces,
    )))
}
impl StructureStart {
    /// A start of `def` (registry index `structure`) from its pieces, at
    /// least one: their box, grown where the structure adapts the terrain.
    pub fn new(structure: usize, def: &StructureDef, chunk: ChunkPos, pieces: Vec<Piece>) -> Self {
        let mut bounding_box = pieces[0].bounding_box();
        let mut override_bounds: Option<BoundingBox> = None;
        let mut has_piece_beardifier = false;
        for (index, piece) in pieces.iter().enumerate() {
            if index != 0 {
                bounding_box.encapsulate(&piece.bounding_box());
            }
            if let Piece::Legacy(legacy) = piece
                && let Some(rigid) = legacy.beardifier()
            {
                has_piece_beardifier = true;
                if rigid.adjustment != TerrainAdjustment::None {
                    let bounds = influence_box(rigid.bounds.minimum(), rigid.bounds.maximum());
                    match &mut override_bounds {
                        Some(union) => union.encapsulate(&bounds),
                        None => override_bounds = Some(bounds),
                    }
                }
            }
        }
        let pieces_bounding_box = bounding_box;
        let has_settling_piece = pieces.iter().any(Piece::settles);
        if def.terrain != TerrainAdjustment::None {
            bounding_box = bounding_box.inflated(12, 12);
        }
        if let Some(bounds) = override_bounds {
            bounding_box.encapsulate(&bounds);
        }
        if let Some(enhanced) = def.enhanced_terrain.as_ref().filter(|e| e.inflate) {
            let r = enhanced.radius();
            bounding_box = bounding_box.inflated(r, r);
        }
        // A start is cached for as long as players are near, and its lists grew
        // by pushes or took over a larger list's buffer: give the slack back.
        let mut pieces = pieces;
        pieces.shrink_to_fit();
        for piece in &mut pieces {
            if let Piece::Pool(piece) = piece {
                piece.junctions.shrink_to_fit();
            }
        }
        let pool_owner = match (&def.kind, pieces.first()) {
            (StructureKind::Mod(ty), Some(Piece::Pool(_))) => Some(ty.ty.clone()),
            _ => None,
        };
        Self {
            structure,
            name: def.name.clone(),
            chunk,
            references: 0,
            pieces,
            bounding_box,
            pieces_bounding_box,
            has_settling_piece,
            has_piece_beardifier,
            pool_owner,
        }
    }
    /// ([`Self::pieces_bounding_box`], [`Self::has_settling_piece`]) for
    /// `pieces`, for a start built field by field instead of through
    /// [`Self::new`] in tests. An empty list bounds the origin point: it
    /// holds no piece, so no position is in one either way the gate
    /// reads it.
    #[cfg(test)]
    pub(crate) fn pieces_summary(pieces: &[Piece]) -> (BoundingBox, bool) {
        let mut union = BoundingBox::new([0; 3], [0; 3]);
        let mut first = true;
        let mut settles = false;
        for piece in pieces {
            if first {
                union = piece.bounding_box();
                first = false;
            } else {
                union.encapsulate(&piece.bounding_box());
            }
            settles |= piece.settles();
        }
        (union, settles)
    }
}
/// PoolAliasLookup.create.
fn resolve_aliases(bindings: &[Value], position: [i32; 3], seed: i64) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if bindings.is_empty() {
        return map;
    }
    let mut random = LegacyRandom::new(seed).fork_positional().at(BlockPos::new(
        position[0],
        position[1],
        position[2],
    ));
    fn visit(binding: &Value, random: &mut LegacyRandom, map: &mut BTreeMap<String, String>) {
        let weighted = |key: &str| -> Option<WeightedList<Value>> {
            let raw: Box<RawValue> = serde_json::from_str(&binding[key].to_string()).ok()?;
            WeightedList::decode(&raw, |v| Ok(serde_json::from_str::<Value>(v.get())?)).ok()
        };
        match binding["type"].as_str().unwrap_or_default() {
            "minecraft:direct" => {
                map.insert(
                    binding["alias"].as_str().unwrap_or_default().to_owned(),
                    binding["target"].as_str().unwrap_or_default().to_owned(),
                );
            }
            "minecraft:random" => {
                if let Some(target) =
                    weighted("targets").and_then(|w| w.sample(random).ok().cloned())
                {
                    map.insert(
                        binding["alias"].as_str().unwrap_or_default().to_owned(),
                        target.as_str().unwrap_or_default().to_owned(),
                    );
                }
            }
            "minecraft:random_group" => {
                if let Some(group) = weighted("groups").and_then(|w| w.sample(random).ok().cloned())
                {
                    for b in group.as_array().into_iter().flatten() {
                        visit(b, random, map);
                    }
                }
            }
            _ => {}
        }
    }
    for binding in bindings {
        visit(binding, &mut random, &mut map);
    }
    map
}
