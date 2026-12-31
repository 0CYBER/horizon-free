use super::*;

/// Says that `what` `name` never generates, as neither the game nor a mod has its `ty`: the only
/// clue that a mod is missing or its code was left behind. Once each, however often a registry
/// is built.
fn warn_unprovided(what: &str, name: &str, kind: &str, ty: &str) {
    static WARNED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let line = format!("{what} {name} won't generate: nothing provides its {kind} {ty}");
    // Record the warning and release the lock before a logger can re-enter or panic.
    let first = WARNED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(line.clone());
    if first {
        log::warn!("Horizon: {line}");
    }
}
impl StructureRegistry {
    pub fn new(
        structures: &BTreeMap<String, String>,
        sets: &BTreeMap<String, String>,
        pools: BTreeMap<String, String>,
        biome_set: &dyn Fn(&Value) -> Result<BTreeSet<BiomeId>, DecodeError>,
        // The structure types the executable's mods registered, looked up
        // before `Unsupported` (`"type": "modid:tower"`).
        mod_types: &ModStructureTypes,
    ) -> Result<Self, DecodeError> {
        let mut defs = Vec::new();
        for (name, json) in structures {
            let v: Value = serde_json::from_str(json)?;
            let draws = match v["type"].as_str() {
                Some("yungsapi:yung_jigsaw") => super::super::jigsaw::Draws::Yung,
                _ => super::super::jigsaw::Draws::Vanilla,
            };
            let kind = match v["type"].as_str().unwrap_or_default() {
                "minecraft:jigsaw" | "yungsapi:yung_jigsaw" => {
                    let (depth, max_distance) = jigsaw_depth_and_reach(&v);
                    let def = JigsawDef {
                        draws,
                        start_pool: v["start_pool"].as_str().unwrap_or_default().to_owned(),
                        start_jigsaw: v["start_jigsaw_name"].as_str().map(str::to_owned),
                        max_depth: depth.and_then(|d| i32::try_from(d).ok()).unwrap_or(0),
                        start_height: HeightProvider::from_json(&v["start_height"].to_string())?,
                        use_expansion_hack: v["use_expansion_hack"].as_bool().unwrap_or(false),
                        project_to: v["project_start_to_heightmap"].as_str().and_then(heightmap),
                        max_distance: max_distance.map(|d| d as i32),
                        aliases: v["pool_aliases"].as_array().cloned().unwrap_or_default(),
                        padding: pair(v.get("dimension_padding"), "bottom", "top", 0, 0)
                            .map(|d| d as i32),
                        waterlogging: v["liquid_settings"].as_str() != Some("ignore_waterlogging"),
                        checks: super::super::start_checks::StartChecks::decode(
                            v.get("horizon:start_checks"),
                        ),
                        piece_limited: v
                            .get("horizon:piece_limited")
                            .map(super::super::piece_limited::Config::decode),
                    };
                    // JigsawStructure's codec requires `size` and bounds it
                    // and `max_distance_from_center`, and `verifyRange`
                    // bounds the horizontal reach plus the terrain
                    // adaptation's edge: vanilla registers no structure
                    // carrying others, so one that does places nothing here
                    // either rather than reaching past what the generator
                    // allows.
                    if jigsaw_in_range(
                        depth,
                        max_distance,
                        terrain(v["terrain_adaptation"].as_str()),
                    ) {
                        StructureKind::Jigsaw(def)
                    } else {
                        StructureKind::Unsupported("minecraft:jigsaw".into())
                    }
                }
                "minecraft:buried_treasure" => StructureKind::BuriedTreasure,
                "minecraft:igloo" => StructureKind::Igloo,
                "minecraft:swamp_hut" => StructureKind::SwampHut,
                "minecraft:desert_pyramid" => StructureKind::DesertPyramid,
                "minecraft:jungle_temple" => StructureKind::JungleTemple,
                "minecraft:woodland_mansion" => StructureKind::Mansion,
                "minecraft:ocean_monument" => StructureKind::Monument(biome_set(
                    &serde_json::json!("#minecraft:required_ocean_monument_surrounding"),
                )?),
                "minecraft:ruined_portal" => StructureKind::RuinedPortal(
                    v["setups"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(super::super::ruined_portal::Setup::decode)
                        .collect(),
                ),
                "minecraft:shipwreck" => StructureKind::Shipwreck {
                    beached: v["is_beached"].as_bool().unwrap_or(false),
                },
                "minecraft:ocean_ruin" => StructureKind::OceanRuin {
                    warm: v["biome_temp"].as_str() == Some("warm"),
                    large: v["large_probability"].as_f64().unwrap_or(0.) as f32,
                    cluster: v["cluster_probability"].as_f64().unwrap_or(0.) as f32,
                },
                "minecraft:mineshaft" => StructureKind::Mineshaft {
                    mesa: v["mineshaft_type"].as_str() == Some("mesa"),
                    blocking: Arc::new(biome_set(&Value::String(
                        "#minecraft:mineshaft_blocking".into(),
                    ))?),
                },
                "minecraft:stronghold" => StructureKind::Stronghold,
                "minecraft:fortress" => StructureKind::Fortress,
                "minecraft:end_city" => StructureKind::EndCity,
                "minecraft:nether_fossil" => StructureKind::NetherFossil(
                    HeightProvider::from_json(&v["height"].to_string())?,
                ),
                "horizon:formations" => match super::super::formations::Def::decode(&v) {
                    Ok(def) => StructureKind::Formations(def),
                    Err(_) => StructureKind::Unsupported("horizon:formations".into()),
                },
                other => match mod_types.get(other) {
                    Some(ty) => StructureKind::Mod(ModType {
                        id: other.to_owned(),
                        ty: ty.clone(),
                        config: ty.prepare_config(&v).map_err(|error| {
                            DecodeError::Registry(format!("structure {name}: {error}"))
                        })?,
                    }),
                    None => {
                        warn_unprovided("structure", name, "type", other);
                        StructureKind::Unsupported(other.to_owned())
                    }
                },
            };
            defs.push(StructureDef {
                name: name.clone(),
                kind,
                biomes: biome_set(&v["biomes"])?,
                step: STEPS
                    .iter()
                    .position(|s| Some(*s) == v["step"].as_str())
                    .unwrap_or(4),
                terrain: terrain(v["terrain_adaptation"].as_str()),
                enhanced_terrain: v
                    .get("horizon:enhanced_terrain_adaptation")
                    .map(super::super::enhanced_terrain::StructureAdaptation::decode)
                    .transpose()?,
            });
        }
        let index = |name: &str| defs.iter().position(|d| d.name == name);
        let mut out = Vec::new();
        for (name, json) in sets {
            let v: Value = serde_json::from_str(json)?;
            let p = &v["placement"];
            // AbstractSpreadingStructurePlacement's codec: `frequency` is a
            // floatRange(0.0F, 1.0F) and the salt any int.
            let frequency = p["frequency"].as_f64().unwrap_or(1.);
            if !(0. ..=1.).contains(&frequency) {
                return Err(DecodeError::Field("structure set frequency"));
            }
            let placement = match p["type"].as_str().unwrap_or_default() {
                "minecraft:random_spread" => {
                    // The codec's intRange(0, 4096) and
                    // RandomSpreadStructurePlacement.validate: a spread whose
                    // separation reaches its spacing is refused, not clamped
                    // to the grid corners.
                    let spacing = p["spacing"].as_i64().unwrap_or(1);
                    let separation = p["separation"].as_i64().unwrap_or(0);
                    if !(0..=4096).contains(&spacing) || !(0..=4096).contains(&separation) {
                        return Err(DecodeError::Field("random spread spacing range"));
                    }
                    if spacing <= separation {
                        return Err(DecodeError::Field(
                            "random spread spacing not larger than separation",
                        ));
                    }
                    Placement::RandomSpread {
                        spacing: spacing as i32,
                        separation: separation as i32,
                        triangular: p["spread_type"].as_str() == Some("triangular"),
                    }
                }
                "minecraft:dimension_origin" => Placement::DimensionOrigin,
                "minecraft:concentric_rings" => Placement::ConcentricRings {
                    distance: p["distance"].as_i64().unwrap_or(0) as i32,
                    spread: p["spread"].as_i64().unwrap_or(0) as i32,
                    count: p["count"].as_i64().unwrap_or(0) as i32,
                    preferred: biome_set(&p["preferred_biomes"])?,
                },
                id => match super::super::mod_placements::Placed::decode(id, p)? {
                    Some(placed) => Placement::Mod(placed),
                    None => {
                        warn_unprovided("structure set", name, "placement type", id);
                        Placement::Unsupported
                    }
                },
            };
            let mut structures = Vec::new();
            for entry in v["structures"].as_array().into_iter().flatten() {
                // StructureSelectionEntry.CODEC uses ExtraCodecs.POSITIVE_INT.
                let weight = entry["weight"]
                    .as_i64()
                    .filter(|w| (1..=i64::from(i32::MAX)).contains(w))
                    .ok_or(DecodeError::Field("structure set positive int weight"))?;
                if let Some(definition) = entry["structure"].as_str().and_then(index) {
                    structures.push((definition, weight as i32));
                }
            }
            out.push(StructureSet {
                name: name.clone(),
                structures,
                placement,
                salt: p["salt"].as_i64().unwrap_or(0) as i32,
                frequency: frequency as f32,
                locate_offset: {
                    let at = |i: usize| p["locate_offset"][i].as_i64().unwrap_or(0) as i32;
                    [at(0), at(1), at(2)]
                },
                reduction: match p["frequency_reduction_method"].as_str() {
                    Some("legacy_type_1") => Reduction::Legacy1,
                    Some("legacy_type_2") => Reduction::Legacy2,
                    Some("legacy_type_3") => Reduction::Legacy3,
                    _ => Reduction::Default,
                },
                exclusion: p.get("exclusion_zone").map(|z| {
                    (
                        z["other_set"].as_str().unwrap_or_default().to_owned(),
                        z["chunk_count"].as_i64().unwrap_or(0) as i32,
                    )
                }),
                min_distance: p
                    .get("horizon:min_distance_from_world_origin")
                    .and_then(Value::as_i64),
                avoid: p.get("horizon:exclusion_zone").map(|z| Avoid {
                    sets: z["other_sets"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|s| Some(s.as_str()?.to_owned()))
                        .collect(),
                    chunk_count: z["chunk_count"].as_i64().unwrap_or(0) as i32,
                    their_zones: z["their_zones"].as_bool().unwrap_or(true),
                }),
                rings: p.get("horizon:ring_sections").map(RingSections::decode),
                avoid_biomes: p
                    .get("horizon:avoid_biomes")
                    .map(|a| AvoidBiomes::decode(a, biome_set))
                    .transpose()?,
            });
        }
        Ok(Self {
            structures: defs,
            sets: out,
            pools: Pools::new(pools),
            origin: ChunkPos::new(0, 0),
            spread_seed: Default::default(),
            candidate_selectors: None,
        })
    }
    pub(in crate::worldgen) fn bind_candidate_selectors(
        &mut self,
        level: &str,
        generator: &Value,
    ) -> Result<(), DecodeError> {
        self.candidate_selectors = LevelSelectors::bind(level, generator, &self.sets)?;
        Ok(())
    }
    /// `ChunkGenerator.getOrigin`: the dimension origin chunk.
    pub fn dimension_origin(&self) -> ChunkPos {
        self.origin
    }
    /// The origin the generator reports for this dimension.
    pub fn set_dimension_origin(&mut self, origin: ChunkPos) {
        self.origin = origin;
    }
    /// Whether a set is placed by the dimension's origin chunk alone, so the
    /// generator has to work out where its origin is.
    pub fn needs_dimension_origin(&self) -> bool {
        self.sets
            .iter()
            .any(|set| matches!(set.placement, Placement::DimensionOrigin))
    }
    /// ChunkGeneratorStructureState.generatePositions: the ring positions of
    /// each concentric-ring set among `possible_sets` before their biome
    /// searches (set index, searches in order).
    pub fn ring_searches(
        &self,
        possible_sets: &[usize],
        seed: i64,
    ) -> Vec<(usize, Vec<super::super::stronghold::RingSearch>)> {
        possible_sets
            .iter()
            .filter_map(|&i| match &self.sets[i].placement {
                Placement::ConcentricRings {
                    distance,
                    spread,
                    count,
                    ..
                } => Some((
                    i,
                    super::super::stronghold::ring_searches(seed, *distance, *spread, *count),
                )),
                _ => None,
            })
            .collect()
    }
    /// Keep the original full search trigger when a rule targets a ring.
    /// Vanilla's outpost-to-village exclusion cannot reach a stronghold.
    pub(crate) fn ring_zone_reach(&self) -> Option<i32> {
        let is_ring = |name: &str| {
            self.sets.iter().any(|set| {
                set.name == name && matches!(set.placement, Placement::ConcentricRings { .. })
            })
        };
        self.sets
            .iter()
            .any(|set| {
                set.exclusion
                    .as_ref()
                    .is_some_and(|(name, _)| is_ring(name))
                    || set
                        .avoid
                        .as_ref()
                        .is_some_and(|a| a.sets.iter().any(|name| is_ring(name)))
            })
            .then(|| self.zone_reach())
    }

    /// Ask the mod placements among `possible_sets` for their chunks, once, before any chunk is
    /// decided. A registry without one asks nothing.
    pub(in crate::worldgen) fn list_mod_placements(
        &self,
        possible_sets: &[usize],
        seed: i64,
        biomes: &mut super::super::mod_placements::BiomeAt<'_>,
    ) {
        for &i in possible_sets {
            let set = &self.sets[i];
            if let Placement::Mod(placed) = &set.placement {
                placed.list(set.placed(seed), biomes);
            }
        }
    }
    /// The start chunks a set lists rather than works out per chunk: the rings', a mod's.
    pub(in crate::worldgen) fn listed_chunks<'a>(
        set: &'a StructureSet,
        rings: &'a Rings,
    ) -> Option<&'a [ChunkPos]> {
        match &set.placement {
            Placement::Mod(placed) => placed.listed(),
            _ => rings.get(&set.name).map(Vec::as_slice),
        }
    }

    /// How far from a chunk, in chunks, deciding its starts can look at
    /// other sets' start chunks through exclusion zones: every set's zones
    /// summed, a bound on chains that never revisit a set.
    pub fn zone_reach(&self) -> i32 {
        self.sets
            .iter()
            .map(|s| {
                s.exclusion.as_ref().map_or(0, |e| e.1.max(0))
                    + s.avoid.as_ref().map_or(0, |a| a.chunk_count.max(0))
            })
            .sum()
    }
    /// The preferred biomes of a concentric-ring set (empty for others).
    pub fn ring_biomes(&self, set: usize) -> &BTreeSet<BiomeId> {
        static NONE: BTreeSet<BiomeId> = BTreeSet::new();
        match &self.sets[set].placement {
            Placement::ConcentricRings { preferred, .. } => preferred,
            _ => &NONE,
        }
    }
    /// `RandomSpreadStructurePlacement.getPotentialStructureChunk`: the candidate for the
    /// cell containing (`x`, `z`), before any frequency, exclusion or other start checks.
    pub fn potential_chunk(
        &self,
        set: &StructureSet,
        seed: i64,
        x: i32,
        z: i32,
    ) -> Option<ChunkPos> {
        let Placement::RandomSpread {
            spacing,
            separation,
            triangular,
        } = set.placement
        else {
            return None;
        };
        let (gx, gz) = (x.div_euclid(spacing), z.div_euclid(spacing));
        let limit = spacing - separation;
        if let Some(level) = &self.candidate_selectors
            && let Some(select) = level.sets.get(&set.name)
        {
            match select(&StructureCell {
                level: &level.level,
                generator: &level.generator,
                structure_set: &set.name,
                seed,
                cell: [gx, gz],
                spacing,
                separation,
                triangular,
                salt: set.salt,
            }) {
                Candidate::Chunk(chunk)
                    if chunk.x.div_euclid(spacing) == gx
                        && chunk.z.div_euclid(spacing) == gz
                        && chunk.x.rem_euclid(spacing) < limit
                        && chunk.z.rem_euclid(spacing) < limit =>
                {
                    return Some(chunk);
                }
                Candidate::Skip => return None,
                Candidate::Vanilla | Candidate::Chunk(_) => {}
            }
        }
        let mut random = WorldgenRandom::new(LegacyRandom::new(0));
        random.set_large_feature_with_salt(seed, gx, gz, set.salt);
        let spread = |r: &mut WorldgenRandom<LegacyRandom>| {
            if triangular {
                (r.next_int_bound(limit).unwrap_or(0) + r.next_int_bound(limit).unwrap_or(0)) / 2
            } else {
                r.next_int_bound(limit).unwrap_or(0)
            }
        };
        let sx = spread(&mut random);
        let sz = spread(&mut random);
        Some(ChunkPos::new(
            gx.wrapping_mul(spacing).wrapping_add(sx),
            gz.wrapping_mul(spacing).wrapping_add(sz),
        ))
    }
    pub(in crate::worldgen) fn placement_seed(
        &self,
        set: &StructureSet,
        world_seed: i64,
        chunk: ChunkPos,
    ) -> i64 {
        if set.spacing().is_some()
            && let Some(selector) = self.spread_seed.get()
            && selector.applies(chunk)
        {
            return selector.alternate(world_seed);
        }
        world_seed
    }

    /// With custom placement callbacks, the next cell cannot be asked
    /// for until the previous one has been checked.
    pub(in crate::worldgen) fn can_batch_spread(&self, set: &StructureSet) -> bool {
        self.candidate_selectors.is_none() && set.avoid.is_none() && set.exclusion.is_none()
    }

    pub(in crate::worldgen) fn spread_candidates(
        &self,
        set: &StructureSet,
        seed: i64,
        x: i32,
        z: i32,
    ) -> impl Iterator<Item = (ChunkPos, i64)> {
        let alternate = self
            .spread_seed
            .get()
            .map(|s| s.alternate(seed))
            .filter(|&other| other != seed);
        std::iter::once(seed)
            .chain(alternate)
            .filter_map(move |candidate_seed| {
                let chunk = self.potential_chunk(set, candidate_seed, x, z)?;
                (self.placement_seed(set, seed, chunk) == candidate_seed)
                    .then_some((chunk, candidate_seed))
            })
    }

    pub fn is_structure_chunk(
        &self,
        set: &StructureSet,
        seed: i64,
        x: i32,
        z: i32,
        rings: &Rings,
    ) -> bool {
        self.structure_chunk(set, seed, x, z, rings, true)
    }
    /// [`Self::is_structure_chunk`]; without the set's exclusion zones when
    /// `zones` is false.
    pub(super) fn structure_chunk(
        &self,
        set: &StructureSet,
        seed: i64,
        x: i32,
        z: i32,
        rings: &Rings,
        zones: bool,
    ) -> bool {
        // DimensionOriginStructurePlacement names the generator's origin
        // chunk alone: it is no AbstractSpreadingStructurePlacement, so no
        // frequency reduction and no exclusion zone can take that chunk away.
        if matches!(set.placement, Placement::DimensionOrigin) {
            return x == self.origin.x && z == self.origin.z;
        }
        let placed = match &set.placement {
            Placement::DimensionOrigin => unreachable!("handled above"),
            // `RandomSpreadStructurePlacement.isPlacementChunk` uses the
            // same cell candidate as locate, including for recursive exclusions.
            Placement::RandomSpread { .. } => {
                let chunk = ChunkPos::new(x, z);
                let effective = self.placement_seed(set, seed, chunk);
                self.potential_chunk(set, effective, x, z) == Some(chunk)
            }
            Placement::ConcentricRings { .. } => rings
                .get(&set.name)
                .is_some_and(|r| r.contains(&ChunkPos::new(x, z))),
            Placement::Mod(placed) => placed.holds(set.placed(seed), ChunkPos::new(x, z)),
            Placement::Unsupported => false,
        };
        placed && self.candidate_allows_start(set, seed, x, z, rings, zones)
    }
    /// The checks after a candidate is known. Locate has already resolved the cell
    /// and need not resolve it a second time just to test these restrictions.
    pub(in crate::worldgen) fn candidate_allows_start(
        &self,
        set: &StructureSet,
        seed: i64,
        x: i32,
        z: i32,
        rings: &Rings,
        zones: bool,
    ) -> bool {
        if set.rings.as_ref().is_some_and(|r| !r.allows(x, z)) {
            return false;
        }
        // AdvancedRandomSpread.isPlacementChunk, in blocks from the chunk's corner.
        if let Some(d) = set.min_distance {
            let (bx, bz) = (i64::from(x) * 16, i64::from(z) * 16);
            if bx * bx + bz * bz < d * d {
                return false;
            }
        }
        if let Some(avoid) = set.avoid.as_ref().filter(|_| zones)
            && avoid.sets.iter().any(|other| {
                let range = avoid.chunk_count;
                self.has_start_in_range(other, seed, x, z, range, rings, avoid.their_zones)
            })
        {
            return false;
        }
        if set.frequency < 1.
            && !reduce(
                set.reduction,
                self.placement_seed(set, seed, ChunkPos::new(x, z)),
                set.salt,
                x,
                z,
                set.frequency,
            )
        {
            return false;
        }
        match set.exclusion.as_ref().filter(|_| zones) {
            Some((other, range)) => {
                !self.has_start_in_range(other, seed, x, z, *range, rings, true)
            }
            None => true,
        }
    }
    /// ChunkGeneratorStructureState.hasStructureChunkInRange: whether set
    /// `other` places a structure within `range` chunks of (`x`, `z`),
    /// checking its own exclusion zones when `zones` is true.
    pub(super) fn has_start_in_range(
        &self,
        other: &str,
        seed: i64,
        x: i32,
        z: i32,
        range: i32,
        rings: &Rings,
        zones: bool,
    ) -> bool {
        let Some(other) = self.sets.iter().find(|s| s.name == other) else {
            return false;
        };
        let (Some(min_x), Some(max_x), Some(min_z), Some(max_z)) = (
            x.checked_sub(range),
            x.checked_add(range),
            z.checked_sub(range),
            z.checked_add(range),
        ) else {
            return (x - range..=x + range).any(|tx| {
                (z - range..=z + range)
                    .any(|tz| self.structure_chunk(other, seed, tx, tz, rings, zones))
            });
        };
        if min_x > max_x || min_z > max_z {
            return false;
        }
        // When `other` evaluates its own exclusion rules, candidate order is
        // observable (a recursive branch can appear after a match that ends
        // the scan in `(x, z)` order). Preserve strict ascending `(x, z)`
        // evaluation order whenever `candidate_allows_start` can recurse.
        let can_recurse = zones && (other.exclusion.is_some() || other.avoid.is_some());
        let listed = Self::listed_chunks(other, rings);
        match other.placement {
            Placement::DimensionOrigin => {
                (min_x..=max_x).contains(&self.origin.x) && (min_z..=max_z).contains(&self.origin.z)
            }
            Placement::RandomSpread {
                spacing,
                separation,
                ..
            } if spacing > 0 && (0..spacing).contains(&separation) => {
                // Each `spacing x spacing` sector produces at most one candidate per seed.
                let limit = spacing - separation;
                let min_gx = min_x.div_euclid(spacing);
                let max_gx = max_x.div_euclid(spacing);
                let min_gz = min_z.div_euclid(spacing);
                let max_gz = max_z.div_euclid(spacing);
                // Across distinct `gx` sectors, `gx * spacing + sx` is strictly
                // increasing (`0 <= sx < spacing`). Within one `gx` sector, `sx`
                // varies with `gz` when `limit > 1`, so sort that column's
                // in-range candidates by `(x, z)` before recursing.
                let sort_column = can_recurse
                    && limit > 1
                    && (min_gz < max_gz || self.spread_seed.get().is_some());
                let mut column = Vec::new();
                for gx in min_gx..=max_gx {
                    if sort_column {
                        column.clear();
                    }
                    for gz in min_gz..=max_gz {
                        // A chunk inside this cell, so a mod's candidate selector
                        // answers here as it does for locate and placement.
                        let cx = if gx == min_gx {
                            min_x
                        } else {
                            gx.wrapping_mul(spacing)
                        };
                        let cz = if gz == min_gz {
                            min_z
                        } else {
                            gz.wrapping_mul(spacing)
                        };
                        for (ChunkPos { x: px, z: pz }, _) in
                            self.spread_candidates(other, seed, cx, cz)
                        {
                            if (min_x..=max_x).contains(&px) && (min_z..=max_z).contains(&pz) {
                                if sort_column {
                                    column.push((px, pz));
                                } else if self
                                    .candidate_allows_start(other, seed, px, pz, rings, zones)
                                {
                                    return true;
                                }
                            }
                        }
                    }
                    if sort_column {
                        column.sort_unstable();
                        if column.iter().any(|&(px, pz)| {
                            self.candidate_allows_start(other, seed, px, pz, rings, zones)
                        }) {
                            return true;
                        }
                    }
                }
                false
            }
            _ if listed.is_some() => listed.is_some_and(|list| {
                if can_recurse {
                    let mut candidates: Vec<(i32, i32)> = list
                        .iter()
                        .filter(|c| {
                            (min_x..=max_x).contains(&c.x) && (min_z..=max_z).contains(&c.z)
                        })
                        .map(|c| (c.x, c.z))
                        .collect();
                    candidates.sort_unstable();
                    candidates.dedup();
                    candidates.into_iter().any(|(px, pz)| {
                        self.candidate_allows_start(other, seed, px, pz, rings, zones)
                    })
                } else {
                    list.iter().any(|c| {
                        (min_x..=max_x).contains(&c.x)
                            && (min_z..=max_z).contains(&c.z)
                            && self.candidate_allows_start(other, seed, c.x, c.z, rings, zones)
                    })
                }
            }),
            Placement::ConcentricRings { .. } | Placement::Unsupported => false,
            _ => (min_x..=max_x).any(|tx| {
                (min_z..=max_z).any(|tz| self.structure_chunk(other, seed, tx, tz, rings, zones))
            }),
        }
    }
}
impl StructureSet {
    /// The random spread's spacing in chunks (`None` for rings).
    pub fn spacing(&self) -> Option<i32> {
        match self.placement {
            Placement::RandomSpread { spacing, .. } => Some(spacing),
            _ => None,
        }
    }
    /// The set as a mod's placement type sees it.
    fn placed(&self, seed: i64) -> super::super::mod_placements::PlacedSet<'_> {
        super::super::mod_placements::PlacedSet {
            name: &self.name,
            seed,
            salt: self.salt,
        }
    }
    /// Whether a mod's placement type decides the set's chunks.
    pub(in crate::worldgen) fn is_mod_placed(&self) -> bool {
        matches!(self.placement, Placement::Mod(_))
    }
    /// StructurePlacement.getLocatePos: the chunk's corner at y 0, moved by
    /// the set's `locate_offset`.
    pub fn locate_pos(&self, chunk: ChunkPos) -> [i32; 3] {
        let o = self.locate_offset;
        [chunk.x * 16 + o[0], o[1], chunk.z * 16 + o[2]]
    }
}
fn reduce(method: Reduction, seed: i64, salt: i32, x: i32, z: i32, probability: f32) -> bool {
    let mut random = WorldgenRandom::new(LegacyRandom::new(0));
    match method {
        Reduction::Default => {
            random.set_large_feature_with_salt(seed, salt, x, z);
            random.next_float() < probability
        }
        Reduction::Legacy1 => {
            let (cx, cz) = (x >> 4, z >> 4);
            random.set_seed(i64::from(cx ^ (cz << 4)) ^ seed);
            random.next_int();
            random
                .next_int_bound((1. / probability) as i32)
                .unwrap_or(1)
                == 0
        }
        Reduction::Legacy2 => {
            random.set_large_feature_with_salt(seed, x, z, 10_387_320);
            random.next_float() < probability
        }
        Reduction::Legacy3 => {
            random.set_large_feature_seed(seed, x, z);
            random.next_double() < f64::from(probability)
        }
    }
}
