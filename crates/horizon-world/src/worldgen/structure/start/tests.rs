use super::*;
use crate::worldgen::structure::mod_placements::{
    BiomeAt, ModPlacement, ModPlacementType, Placed, PlacedSet,
};
use serde_json::json;

/// A start across an aliased edge shapes the terrain as the same start at the stored side:
/// moved back by the alias's offset, its rigid piece and junction count where they land.
#[test]
fn a_start_across_an_aliased_edge_bears_on_the_terrain_moved_back() {
    use crate::worldgen::structure::{
        Rotation,
        jigsaw::{Junction, PoolElement, PoolPiece, Projection},
    };
    let mut registry = registry(&[("t:a", json!({"type": "minecraft:ocean_monument"}))], &[]);
    registry.structures[0].terrain = TerrainAdjustment::BeardThin;
    let start_at = |registry: &StructureRegistry, x: i32, z: i32| {
        let piece = Piece::from(PoolPiece {
            element: Arc::new(PoolElement::Feature {
                feature: "t:f".into(),
                projection: Projection::Rigid,
                corner_constraint: None,
            }),
            position: [x, 60, z],
            ground_level_delta: 1,
            rotation: Rotation::None,
            bounding_box: BoundingBox::new([x, 60, z], [x + 8, 70, z + 8]),
            junctions: vec![Junction {
                source_x: x + 2,
                source_ground_y: 61,
                source_z: z + 2,
                delta_y: -1,
                dest_projection: Projection::Rigid,
            }],
            waterlogging: false,
        });
        let chunk = ChunkPos::new(x >> 4, z >> 4);
        Arc::new(StructureStart::new(
            0,
            &registry.structures[0],
            chunk,
            vec![piece],
        ))
    };
    let chunk = ChunkPos::new(0, 0);
    let here = beardifier(&registry, &[start_at(&registry, 4, 20)], chunk);
    assert!(here.is_some());
    // The same start a 64-chunk alias east and one 32 chunks south.
    for shift in [[1024, 0], [0, 512]] {
        let across = [(
            vec![start_at(&registry, 4 + shift[0], 20 + shift[1])],
            shift,
        )];
        let moved = beardifier_across(&registry, &[], &across, chunk);
        assert_eq!(format!("{moved:?}"), format!("{here:?}"));
    }
    assert!(beardifier_across(&registry, &[], &[], chunk).is_none());
    // With an enhanced terrain adaptation its kernel pieces and junctions come across too.
    registry.structures[0].enhanced_terrain = Some(
        super::super::enhanced_terrain::StructureAdaptation::decode(&json!({
            "kernel_size": 24, "kernel_distance": 24, "top": "carve",
            "bottom": "none", "rigid_junctions": true
        }))
        .unwrap(),
    );
    let here = beardifier(&registry, &[start_at(&registry, 4, 20)], chunk);
    assert!(format!("{here:?}").contains("KernelPiece"), "{here:?}");
    for shift in [[1024, 0], [0, 512]] {
        let across = [(
            vec![start_at(&registry, 4 + shift[0], 20 + shift[1])],
            shift,
        )];
        let moved = beardifier_across(&registry, &[], &across, chunk);
        assert_eq!(format!("{moved:?}"), format!("{here:?}"));
    }
}

#[test]
fn a_terrain_box_at_the_i32_limits_grows_without_overflowing() {
    assert_eq!(
        influence_box([i32::MIN, i32::MIN + 5, 0], [i32::MAX, i32::MAX - 5, 3]),
        BoundingBox::new([i32::MIN, i32::MIN, -12], [i32::MAX, i32::MAX, 15])
    );
    assert_eq!(
        influence_box([0, 64, 0], [8, 73, 8]),
        BoundingBox::new([-12, 52, -12], [20, 85, 20])
    );
}

fn registry(structures: &[(&str, Value)], sets: &[(&str, Value)]) -> StructureRegistry {
    let text = |l: &[(&str, Value)]| {
        l.iter()
            .map(|(k, v)| ((*k).to_owned(), v.to_string()))
            .collect::<BTreeMap<_, _>>()
    };
    // Biome tags: `#t:one` is biome 1, `#t:two` biome 2.
    StructureRegistry::new(
        &text(structures),
        &text(sets),
        BTreeMap::new(),
        &|v| {
            Ok(match v.as_str() {
                Some("#t:one") => BTreeSet::from([BiomeId(1)]),
                Some("#t:two") => BTreeSet::from([BiomeId(2)]),
                _ => BTreeSet::new(),
            })
        },
        &ModStructureTypes::new(),
    )
    .unwrap()
}

/// A structure or a set whose type nobody provides never generates; the log names it once,
/// however often the registry is built.
#[test]
fn a_type_nobody_provides_is_warned_of_once() {
    let build = || {
        registry(
            &[
                ("t:known", json!({"type": "minecraft:igloo", "biomes": []})),
                ("t:lost", json!({"type": "t:gone", "biomes": []})),
            ],
            &[(
                "t:lost_set",
                json!({"structures": [{"structure": "t:known", "weight": 1}],
                    "placement": {"type": "t:nowhere"}}),
            )],
        )
    };
    crate::test_log::capture();
    build();
    build();
    let said: Vec<_> = crate::test_log::with_records(|records| {
        records.iter().map(|(_, line)| line.clone()).collect()
    });
    assert_eq!(
        said,
        [
            "Horizon: structure t:lost won't generate: nothing provides its type t:gone",
            "Horizon: structure set t:lost_set won't generate: \
             nothing provides its placement type t:nowhere",
        ]
    );
}

#[test]
fn registry_builds_resume_after_a_logger_panics() {
    let build = |name| registry(&[(name, json!({"type": "t:missing", "biomes": []}))], &[]);
    crate::test_log::capture();
    // Hold the capture buffer borrowed so the logger panics when it tries to append.
    let first =
        std::panic::catch_unwind(|| crate::test_log::with_records(|_| build("t:interrupted")));
    assert!(first.is_err());

    build("t:interrupted");
    build("t:later");
    crate::test_log::with_records(|records| {
        assert_eq!(records.len(), 1);
        assert!(records[0].1.contains("t:later"));
    });
}

fn try_registry(placement: Value) -> Result<StructureRegistry, DecodeError> {
    try_weight_registry(placement, json!(1))
}

fn try_weight_registry(placement: Value, weight: Value) -> Result<StructureRegistry, DecodeError> {
    let structures = BTreeMap::from([(
        "t:s".to_owned(),
        json!({"type": "minecraft:igloo", "biomes": []}).to_string(),
    )]);
    let sets = BTreeMap::from([(
        "t:set".to_owned(),
        json!({"structures": [{"structure": "t:s", "weight": weight}],
            "placement": placement})
        .to_string(),
    )]);
    StructureRegistry::new(
        &structures,
        &sets,
        BTreeMap::new(),
        &|_| Ok(BTreeSet::new()),
        &ModStructureTypes::new(),
    )
}

#[test]
fn structure_weights_decode_positive_int() {
    let placement = json!({"type": "minecraft:dimension_origin"});
    for weight in [
        json!(-1),
        json!(0),
        json!(2147483648_i64),
        json!(u64::MAX),
        json!(1.5),
        json!("1"),
        Value::Null,
    ] {
        assert!(
            try_weight_registry(placement.clone(), weight.clone()).is_err(),
            "{weight}"
        );
    }
    for weight in [1, i32::MAX] {
        assert!(try_weight_registry(placement.clone(), json!(weight)).is_ok());
    }
}

#[test]
fn structure_weights_wide_pick_matches_old_small_lists() {
    for weights in [[1, 1, 1], [1, 2, 5], [7, 3, 1]] {
        let options: Vec<_> = weights.into_iter().enumerate().collect();
        for seed in -20..20 {
            let mut old = LegacyRandom::new(seed);
            let mut new = old.clone();
            let mut choice = old.next_int_bound(weights.iter().sum()).unwrap();
            let expected = weights.iter().position(|w| {
                choice -= w;
                choice < 0
            });
            assert_eq!(pick_structure(&options, &mut new), expected);
            assert_eq!(new.next_long(), old.next_long());
        }
    }
    let mut options = vec![(0, i32::MAX), (1, i32::MAX), (2, i32::MAX)];
    let mut random = LegacyRandom::new(71);
    while !options.is_empty() {
        let index = pick_structure(&options, &mut random).unwrap();
        options.remove(index);
    }
}

#[test]
fn a_random_spread_needs_more_spacing_than_separation() {
    // RandomSpreadStructurePlacement.validate: "Spacing has to be larger
    // than separation", and the codec's intRange(0, 4096) on both.
    let spread = |spacing: i64, separation: i64| {
        json!({"type": "minecraft:random_spread", "spacing": spacing,
            "separation": separation})
    };
    assert!(try_registry(spread(8, 8)).is_err(), "separation == spacing");
    assert!(try_registry(spread(4, 8)).is_err(), "separation > spacing");
    assert!(try_registry(spread(0, 0)).is_err(), "both zero");
    assert!(try_registry(spread(4097, 0)).is_err(), "spacing past 4096");
    assert!(try_registry(spread(8, -1)).is_err(), "negative separation");
    assert!(try_registry(spread(8, 7)).is_ok());
    assert!(try_registry(spread(4096, 0)).is_ok());
}

#[test]
fn a_structure_set_frequency_is_a_fraction() {
    // Codec.floatRange(0.0F, 1.0F) on frequency.
    let set = |frequency: Value| {
        json!({"type": "minecraft:random_spread", "spacing": 8, "separation": 4,
            "frequency": frequency})
    };
    assert!(try_registry(set(json!(1.5))).is_err());
    assert!(try_registry(set(json!(-0.25))).is_err());
    assert!(try_registry(set(json!(1.0))).is_ok());
    assert!(try_registry(set(json!(0.0))).is_ok());
}

#[test]
fn selecting_a_candidate_does_not_bypass_frequency_or_distance() {
    let chosen = ChunkPos::new(1, 2);
    for limits in [
        json!({"frequency": 0.0}),
        json!({"horizon:min_distance_from_world_origin": 80}),
    ] {
        let mut placement =
            json!({"type": "minecraft:random_spread", "spacing": 12, "separation": 2});
        placement
            .as_object_mut()
            .unwrap()
            .extend(limits.as_object().unwrap().clone());
        let mut registry = try_registry(placement).unwrap();
        registry.candidate_selectors = Some(Box::new(LevelSelectors {
            level: "t:level".into(),
            generator: "minecraft:noise".into(),
            sets: BTreeMap::from([(
                "t:set".into(),
                Arc::new(move |_: &StructureCell<'_>| Candidate::Chunk(chosen)) as _,
            )]),
        }));
        let set = &registry.sets[0];
        assert_eq!(registry.potential_chunk(set, 42, 0, 0), Some(chosen));
        assert!(!registry.is_structure_chunk(set, 42, chosen.x, chosen.z, &Rings::new()));
    }
}

#[test]
fn dimension_origin_places_the_generators_origin_chunk_alone() {
    let mut r = registry(
        &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
        &[(
            "t:origin",
            json!({"structures": [{"structure": "t:s", "weight": 1}],
                "placement": {"type": "minecraft:dimension_origin"}}),
        )],
    );
    let set =
        |r: &StructureRegistry, name: &str| r.sets.iter().position(|set| set.name == name).unwrap();
    let at = |r: &StructureRegistry, x: i32, z: i32| {
        r.is_structure_chunk(&r.sets[set(r, "t:origin")], 0, x, z, &Rings::new())
    };
    // ChunkGenerator.getOrigin is chunk 0 0 until a generator says otherwise.
    assert_eq!(r.dimension_origin(), ChunkPos::new(0, 0));
    assert!(at(&r, 0, 0), "the origin chunk holds the start");
    assert!(!at(&r, 1, 0));
    assert!(!at(&r, 0, -1));
    assert!(r.needs_dimension_origin());
    r.set_dimension_origin(ChunkPos::new(-37, 12));
    assert!(at(&r, -37, 12));
    assert!(!at(&r, 0, 0), "the origin moved with the generator's");
    assert!(!at(&r, -36, 12));
    assert!(!at(&r, -37, 13));
}

#[test]
fn dimension_origin_ignores_a_frequency_and_an_exclusion_zone() {
    // DimensionOriginStructurePlacement is no
    // AbstractSpreadingStructurePlacement: the generator's origin chunk
    // decides alone, with no frequency reduction and no exclusion zone.
    let mut r = registry(
        &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
        &[
            (
                "t:origin",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:dimension_origin",
                        "frequency": 0.0,
                        "exclusion_zone": {"other_set": "t:other", "chunk_count": 8}}}),
            ),
            (
                "t:other",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread", "spacing": 1,
                        "separation": 0, "salt": 1}}),
            ),
        ],
    );
    let set =
        |r: &StructureRegistry, name: &str| r.sets.iter().position(|set| set.name == name).unwrap();
    r.set_dimension_origin(ChunkPos::new(2, 2));
    // The other set spreads over every chunk, so its zone covers the origin.
    assert!(r.is_structure_chunk(&r.sets[set(&r, "t:other")], 0, 2, 2, &Rings::new()));
    assert!(r.is_structure_chunk(&r.sets[set(&r, "t:origin")], 0, 2, 2, &Rings::new()));
    assert!(!r.is_structure_chunk(&r.sets[set(&r, "t:origin")], 0, 3, 2, &Rings::new()));
}

#[test]
fn spread_exclusions_use_each_candidates_own_seed() {
    #[derive(Debug)]
    struct Boundary;
    impl SpreadSeed for Boundary {
        fn alternate(&self, _: i64) -> i64 {
            123456789
        }
        fn applies(&self, chunk: ChunkPos) -> bool {
            chunk.x.abs() > 10 || chunk.z.abs() > 10
        }
    }
    let r = registry(
        &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
        &[
            (
                "t:source",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                "placement": {"type": "minecraft:random_spread", "spacing": 8,
                    "separation": 0, "salt": 4,
                    "exclusion_zone": {"other_set": "t:target", "chunk_count": 2}}}),
            ),
            (
                "t:target",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                "placement": {"type": "minecraft:random_spread", "spacing": 8,
                    "separation": 0, "salt": 0}}),
            ),
        ],
    );
    r.spread_seed.set(Arc::new(Boundary)).unwrap();
    let rings = Rings::new();
    let source = &r.sets[0];
    let target = &r.sets[1];
    // The target cell has two valid candidates. Only the original one
    // at (9,7) falls within two chunks of the alternate source at (11,5).
    assert!(r.is_structure_chunk(target, 0, 9, 7, &rings));
    assert!(r.is_structure_chunk(target, 0, 11, 0, &rings));
    assert!(!r.is_structure_chunk(source, 0, 11, 5, &rings));
    let located: Vec<_> = r
        .spread_candidates(source, 0, 8, 0)
        .filter(|(p, _)| r.candidate_allows_start(source, 0, p.x, p.z, &rings, true))
        .map(|(p, _)| p)
        .collect();
    assert!(!located.contains(&ChunkPos::new(11, 5)));
}

#[test]
fn only_exclusions_that_can_reach_rings_extend_the_search() {
    let spread = |extra: Value| {
        let mut placement = json!({"type": "minecraft:random_spread",
            "spacing": 2, "separation": 1, "salt": 0});
        placement
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({"structures": [{"structure": "t:s", "weight": 1}], "placement": placement})
    };
    let reach = |rule: Value| {
        registry(
            &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
            &[
                (
                    "t:rings",
                    json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:concentric_rings", "distance": 32,
                        "spread": 3, "count": 128, "preferred_biomes": "#t:one", "salt": 0}}),
                ),
                (
                    "t:a",
                    spread(json!({"exclusion_zone": {"other_set": "t:b", "chunk_count": 10}})),
                ),
                ("t:b", spread(rule)),
            ],
        )
        .ring_zone_reach()
    };
    assert_eq!(reach(json!({})), None);
    assert_eq!(
        reach(json!({"exclusion_zone": {"other_set": "t:rings", "chunk_count": 2}})),
        Some(12)
    );
    assert_eq!(
        reach(json!({"horizon:exclusion_zone": {"other_sets": ["t:rings"], "chunk_count": 3}})),
        Some(13)
    );
}

#[test]
fn exclusion_zones_may_skip_the_other_sets_own() {
    let set = |avoid: Value| {
        json!({"structures": [{"structure": "t:s", "weight": 1}],
            "placement": {"type": "minecraft:random_spread", "spacing": 1, "separation": 0,
                "salt": 1, "horizon:exclusion_zone": avoid}})
    };
    let r = registry(
        &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
        &[
            ("t:c", set(json!({"other_sets": [], "chunk_count": 0}))),
            // Every chunk is b's spread chunk, and c keeps b out of all.
            ("t:b", set(json!({"other_sets": ["t:c"], "chunk_count": 1}))),
            (
                "t:full",
                set(json!({"other_sets": ["t:b"], "chunk_count": 1})),
            ),
            (
                "t:spread",
                set(json!({"other_sets": ["t:b"], "chunk_count": 1, "their_zones": false})),
            ),
        ],
    );
    let chunk = |name: &str| {
        let s = r.sets.iter().find(|s| s.name == name).unwrap();
        r.is_structure_chunk(s, 0, 5, -3, &Rings::new())
    };
    assert!(!chunk("t:b"));
    assert!(
        chunk("t:full"),
        "b places nothing once its own zone is checked"
    );
    assert!(!chunk("t:spread"), "b's spread alone is in range");
}

#[test]
fn ring_sections_keep_the_odd_rings() {
    let rings = RingSections::decode(
        &json!({"distance_to_first_ring": 80, "thickness": 96, "max_section": 3}),
    );
    // (d + 16) / 96: 0 inside 80 chunks, 1 to 175, 2 to 271, 3 to 367.
    assert!(!rings.allows(79, 0));
    assert!(rings.allows(80, 0));
    assert!(rings.allows(0, -175));
    assert!(!rings.allows(176, 0));
    assert!(rings.allows(272, 0));
    assert!(!rings.allows(464, 0), "section 5 is past max_section 3");
    // Java's int square wraps: 50,000² + 0 is negative, its root NaN, 0.
    assert!(!rings.allows(50_000, 0));
    let open = RingSections::decode(&json!({"distance_to_first_ring": 80, "thickness": 96}));
    assert!(open.allows(464, 0));
}

#[test]
fn avoid_biomes_samples_around_the_middle_block() {
    let r = registry(
        &[],
        &[(
            "yung:temples",
            json!({"structures": [], "placement": {"type": "minecraft:random_spread",
                "spacing": 24, "separation": 8, "salt": 1,
                "horizon:avoid_biomes": {"biomes": ["#t:one", "#t:two"],
                    "radius": 48, "step": 2, "y": 120}}}),
        )],
    );
    let avoid = r.sets[0].avoid_biomes.as_ref().unwrap();
    assert_eq!(avoid.biomes, BTreeSet::from([BiomeId(1), BiomeId(2)]));
    // Chunk (1, -1): middle block (24, 120, -8), quart (6, 30, -2).
    let mut asked = Vec::new();
    assert!(!avoid.near(ChunkPos::new(1, -1), |q| {
        asked.push(q);
        BiomeId(0)
    }));
    assert_eq!(asked[0], [6, 30, -2]);
    // Every even offset within 12 quarts, once: 13 x 13.
    assert_eq!(asked.len(), 169);
    assert!(asked.contains(&[6 - 12, 30, -2 + 12]));
    assert!(!asked.contains(&[7, 30, -2]));
    // An ocean on the edge of the square is found.
    assert!(avoid.near(ChunkPos::new(1, -1), |q| {
        BiomeId(if q == [18, 30, 10] { 2 } else { 0 })
    }));
}

/// `{"every": n}`: the chunks whose x and z divide by n, or with `"listed"` those of them
/// within 2n of the origin, listed. Lists nothing where the origin's biome is unknown.
struct Grid;
struct GridPlacement {
    every: i32,
    listed: bool,
}
impl ModPlacementType for Grid {
    fn decode(&self, json: &str) -> Result<Arc<dyn ModPlacement>, String> {
        let v: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        for shared in v.as_object().unwrap().keys() {
            assert!(["every", "listed"].contains(&shared.as_str()), "{shared}");
        }
        Ok(Arc::new(GridPlacement {
            every: v["every"].as_i64().ok_or("no every")? as i32,
            listed: v["listed"].as_bool().unwrap_or(false),
        }))
    }
}
impl ModPlacement for GridPlacement {
    fn chunks(&self, set: PlacedSet<'_>, biomes: &mut BiomeAt<'_>) -> Option<Vec<ChunkPos>> {
        assert_eq!((set.seed, set.salt), (77, 5));
        if !self.listed {
            return None;
        }
        if biomes([0, 0, 0]).is_none() {
            return Some(Vec::new());
        }
        let line = [-2, -1, 0, 1, 2].map(|n| n * self.every);
        Some(
            line.iter()
                .flat_map(|&x| line.map(|z| ChunkPos::new(x, z)))
                .collect(),
        )
    }
    fn is_placement_chunk(&self, _: PlacedSet<'_>, chunk: ChunkPos) -> bool {
        !self.listed && chunk.x % self.every == 0 && chunk.z % self.every == 0
    }
}
fn grid(name: &str, placement: Value) -> StructureSet {
    let base = json!({"structures": [], "placement": {"type": "minecraft:dimension_origin",
        "salt": placement["salt"], "frequency": placement["frequency"],
        "exclusion_zone": placement["exclusion_zone"]}});
    let mut set = registry(&[], &[(name, base)]).sets.remove(0);
    if placement["exclusion_zone"].is_null() {
        set.exclusion = None;
    }
    set.placement = Placement::Mod(Placed::decode_as(&Grid, "test:grid", &placement).unwrap());
    set
}

/// A mod's placement names the chunks, by list or one by one; the set's frequency and
/// exclusion zones still take chunks away, its own and those of sets that avoid it.
#[test]
fn a_mod_placement_names_chunks_and_keeps_the_sets_own_rules() {
    let mut r = registry(&[], &[]);
    r.sets = vec![
        grid("t:asked", json!({"every": 8, "salt": 5})),
        grid("t:listed", json!({"every": 8, "listed": true, "salt": 5})),
        grid("t:never", json!({"every": 8, "salt": 5, "frequency": 0.0})),
        grid(
            "t:avoids",
            json!({"every": 1, "salt": 5,
                "exclusion_zone": {"other_set": "t:listed", "chunk_count": 2}}),
        ),
    ];
    let rings = Rings::new();
    let at = |r: &StructureRegistry, set: usize, x, z| {
        r.is_structure_chunk(&r.sets[set], 77, x, z, &rings)
    };
    // Before the lists, as a set the dimension can't generate stays.
    assert!(at(&r, 0, 8, 8) && !at(&r, 0, 8, 1) && !at(&r, 1, 8, 8));
    r.list_mod_placements(&[0, 1, 2, 3], 77, &mut |_| Some("minecraft:plains".into()));

    assert!(at(&r, 0, 8, -16) && at(&r, 0, 800, 0) && !at(&r, 0, 8, 1));
    assert!(at(&r, 1, 8, -16) && !at(&r, 1, 800, 0) && !at(&r, 1, 8, 1));
    assert!(!at(&r, 2, 8, 8));
    // Within 2 chunks of a listed start, and just past it.
    assert!(!at(&r, 3, 10, 10) && !at(&r, 3, 8, 8));
    assert!(at(&r, 3, 11, 8) && at(&r, 3, 19, 8));
    assert_eq!(
        StructureRegistry::listed_chunks(&r.sets[1], &rings).map(<[_]>::len),
        Some(25)
    );
    assert!(StructureRegistry::listed_chunks(&r.sets[0], &rings).is_none());

    // Asked once: a later answer about the biomes doesn't change the list.
    r.list_mod_placements(&[1], 77, &mut |_| None);
    assert!(at(&r, 1, 8, 8));
}

/// A set the dimension can't generate is not asked for its list, but another set's exclusion
/// zone still finds the chunks it decides one by one, as it finds a random spread's.
#[test]
fn an_exclusion_zone_finds_a_mod_set_the_dimension_cannot_generate() {
    let mut r = registry(&[], &[]);
    r.sets = vec![
        grid("t:elsewhere", json!({"every": 8, "salt": 5})),
        grid(
            "t:avoids",
            json!({"every": 1, "salt": 5,
                "exclusion_zone": {"other_set": "t:elsewhere", "chunk_count": 2}}),
        ),
    ];
    r.list_mod_placements(&[1], 77, &mut |_| Some("minecraft:plains".into()));
    let rings = Rings::new();
    let at = |x, z| r.is_structure_chunk(&r.sets[1], 77, x, z, &rings);
    assert!(!at(10, 10) && !at(8, 8));
    assert!(at(11, 8));

    // One that only lists its chunks has none there, as a set of rings has none.
    r.sets[0] = grid(
        "t:elsewhere",
        json!({"every": 8, "listed": true, "salt": 5}),
    );
    assert!(r.is_structure_chunk(&r.sets[1], 77, 8, 8, &rings));
    r.list_mod_placements(&[0], 77, &mut |_| Some("minecraft:plains".into()));
    assert!(!r.is_structure_chunk(&r.sets[1], 77, 8, 8, &rings));
}

/// Lists this many chunks.
struct Many(i32);
impl ModPlacement for Many {
    fn chunks(&self, _: PlacedSet<'_>, _: &mut BiomeAt<'_>) -> Option<Vec<ChunkPos>> {
        Some((0..self.0).map(|x| ChunkPos::new(x, 0)).collect())
    }
    fn is_placement_chunk(&self, _: PlacedSet<'_>, _: ChunkPos) -> bool {
        unreachable!("it listed its chunks")
    }
}
impl ModPlacementType for Many {
    fn decode(&self, _: &str) -> Result<Arc<dyn ModPlacement>, String> {
        Ok(Arc::new(Many(self.0)))
    }
}
fn list_many(count: i32) -> StructureRegistry {
    let mut r = registry(&[], &[]);
    let mut set = grid("t:many", json!({"every": 1, "salt": 5}));
    set.placement =
        Placement::Mod(Placed::decode_as(&Many(count), "test:many", &json!({})).unwrap());
    r.sets = vec![set];
    r.list_mod_placements(&[0], 77, &mut |_| None);
    r
}

#[test]
fn a_mod_placement_lists_as_many_chunks_as_rings_may_have() {
    let r = list_many(4095);
    let rings = Rings::new();
    let listed = StructureRegistry::listed_chunks(&r.sets[0], &rings).unwrap();
    assert_eq!((listed.len(), listed[7]), (4095, ChunkPos::new(7, 0)));
    assert!(r.is_structure_chunk(&r.sets[0], 77, 4094, 0, &rings));
    assert!(!r.is_structure_chunk(&r.sets[0], 77, 4095, 0, &rings));
}

#[test]
#[should_panic(expected = "test:many listed 4096 chunks for t:many, more than 4095")]
fn a_mod_placement_that_lists_more_is_refused_by_name() {
    list_many(4096);
}

/// A config the type refuses refuses the set, naming the type; an unknown type places nothing.
#[test]
fn a_mod_placements_bad_config_refuses_the_set() {
    let refused = Placed::decode_as(&Grid, "test:grid", &json!({"salt": 5})).unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("structure placement type test:grid: no every"),
        "{refused}"
    );
    assert!(Placed::decode("test:absent", &json!({})).unwrap().is_none());
    let r = try_registry(json!({"type": "test:absent", "salt": 1})).unwrap();
    assert!(!r.is_structure_chunk(&r.sets[0], 1, 0, 0, &Rings::new()));
}

#[test]
fn has_start_in_range_matches_bruteforce_across_placements_and_bounds() {
    let mut r = registry(
        &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
        &[
            (
                "t:linear",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread",
                        "spacing": 16, "separation": 4, "salt": 10387312}}),
            ),
            (
                "t:non_pow2",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread",
                        "spacing": 30, "separation": 7, "salt": 34222645}}),
            ),
            (
                "t:sep_zero",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread",
                        "spacing": 8, "separation": 0, "salt": 99112233}}),
            ),
            (
                "t:triangular",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread",
                        "spacing": 12, "separation": 3, "spread_type": "triangular",
                        "salt": 14357617, "frequency": 0.45}}),
            ),
            (
                "t:excluded",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread",
                        "spacing": 6, "separation": 1, "salt": 777,
                        "exclusion_zone": {"other_set": "t:sep_zero", "chunk_count": 3}}}),
            ),
            (
                "t:min_dist",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread",
                        "spacing": 6, "separation": 1, "salt": 778,
                        "exclusion_zone": {"other_set": "t:sep_zero", "chunk_count": 3},
                        "horizon:min_distance_from_world_origin": 64}}),
            ),
            (
                "t:origin",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:dimension_origin"}}),
            ),
            (
                "t:rings",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:concentric_rings",
                        "distance": 32, "spread": 3, "count": 4, "preferred_biomes": [],
                        "salt": 55, "frequency": 0.5}}),
            ),
            (
                "t:sep_eq",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread",
                        "spacing": 8, "separation": 0, "salt": 123}}),
            ),
            (
                "t:sep_gt",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread",
                        "spacing": 6, "separation": 0, "salt": 456}}),
            ),
            (
                "t:unsupported",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:dimension_origin"}}),
            ),
        ],
    );
    // Exercise defensive fallback paths for invalid separation >= spacing and Unsupported.
    for set in &mut r.sets {
        match set.name.as_str() {
            "t:sep_eq" => {
                set.placement = Placement::RandomSpread {
                    spacing: 8,
                    separation: 8,
                    triangular: false,
                };
            }
            "t:sep_gt" => {
                set.placement = Placement::RandomSpread {
                    spacing: 6,
                    separation: 9,
                    triangular: false,
                };
            }
            "t:unsupported" => {
                set.placement = Placement::Unsupported;
            }
            _ => {}
        }
    }
    r.set_dimension_origin(ChunkPos::new(-17, 23));
    let mut rings = Rings::new();
    rings.insert(
        "t:rings".to_owned(),
        vec![
            ChunkPos::new(-12, 5),
            ChunkPos::new(0, 0),
            ChunkPos::new(41, -38),
            ChunkPos::new(i32::MAX - 3, i32::MIN + 4),
        ],
    );

    let brute_force = |name: &str, seed: i64, x: i32, z: i32, range: i32, zones: bool| {
        let Some(other) = r.sets.iter().find(|s| s.name == name) else {
            return false;
        };
        (x - range..=x + range).any(|tx| {
            (z - range..=z + range).any(|tz| r.structure_chunk(other, seed, tx, tz, &rings, zones))
        })
    };

    let names = [
        "t:linear",
        "t:non_pow2",
        "t:sep_zero",
        "t:triangular",
        "t:excluded",
        "t:min_dist",
        "t:origin",
        "t:rings",
        "t:sep_eq",
        "t:sep_gt",
        "t:unsupported",
        "t:missing",
    ];
    let coords = [
        (0, 0),
        (-17, 23),
        (-15, 20),
        (-35, -28),
        (19, -44),
        (i32::MAX - 10, i32::MAX - 10),
        (i32::MIN + 10, i32::MIN + 10),
        // `min_x == i32::MIN`: with spacing 30, `i32::MIN.div_euclid(30) * 30 < i32::MIN`,
        // so widening to i64 is required to match Java's 32-bit `gx * spacing + sx`.
        (i32::MIN + 2, i32::MIN + 2),
        (i32::MAX - 3, i32::MIN + 4),
    ];
    let mut saw_true = false;
    let mut saw_false = false;
    for seed in [0_i64, 12345, -987_654_321] {
        for name in names {
            for &(x, z) in &coords {
                // `min_distance` squares `x * 16` in `i64`; stay within its representable range.
                if name == "t:min_dist" && (x.unsigned_abs() > 100 || z.unsigned_abs() > 100) {
                    continue;
                }
                for range in [-1_i32, 0, 2, 10] {
                    let margin = if name == "t:excluded" {
                        range.saturating_add(10)
                    } else {
                        range
                    };
                    if x.checked_sub(margin).is_none()
                        || x.checked_add(margin).is_none()
                        || z.checked_sub(margin).is_none()
                        || z.checked_add(margin).is_none()
                    {
                        continue;
                    }
                    for zones in [false, true] {
                        let actual = r.has_start_in_range(name, seed, x, z, range, &rings, zones);
                        let expected = brute_force(name, seed, x, z, range, zones);
                        assert_eq!(
                            actual, expected,
                            "mismatch for {name} seed={seed} ({x},{z}) range={range} zones={zones}"
                        );
                        saw_true |= actual;
                        saw_false |= !actual;
                    }
                }
            }
        }
    }
    assert!(
        saw_true && saw_false,
        "test must cover both hits and misses"
    );
}

#[test]
fn has_start_in_range_preserves_xz_order_for_recursive_exclusions() {
    let r = registry(
        &[("t:s", json!({"type": "minecraft:igloo", "biomes": []}))],
        &[
            // Linear RandomSpread mutual recursion: within `gx = 0`, `gz = 0`
            // produces `(8, 11)` (recursive trap with `t:spread_b` at `(10, 11)`),
            // while `gz = 1` produces `(5, 22)` (smaller `x`, matches first in
            // `(x, z)` order and ends the scan without recursing into `(8, 11)`).
            (
                "t:spread_a",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread",
                        "spacing": 16, "separation": 4, "salt": 35,
                        "exclusion_zone": {"other_set": "t:spread_b", "chunk_count": 2}}}),
            ),
            (
                "t:spread_b",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread",
                        "spacing": 16, "separation": 4, "salt": 34,
                        "exclusion_zone": {"other_set": "t:spread_a", "chunk_count": 2}}}),
            ),
            // Negative-coordinate RandomSpread with mutually recursive
            // `horizon:exclusion_zone` (`their_zones: true`): within `gx = -1`,
            // `gz = -1` produces `(-6, -6)` (recursive trap) while `gz = 0`
            // produces `(-11, 4)` (smaller `x`, matches first).
            (
                "t:neg_a",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                "placement": {"type": "minecraft:random_spread",
                    "spacing": 16, "separation": 4, "salt": 26,
                    "horizon:exclusion_zone": {
                        "other_sets": ["t:neg_b"], "chunk_count": 2, "their_zones": true
                    }}}),
            ),
            (
                "t:neg_b",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                "placement": {"type": "minecraft:concentric_rings",
                    "distance": 32, "spread": 3, "count": 1, "preferred_biomes": [],
                    "horizon:exclusion_zone": {
                        "other_sets": ["t:neg_a"], "chunk_count": 2, "their_zones": true
                    }}}),
            ),
            // Triangular RandomSpread with mutually recursive `exclusion_zone`:
            // within `gx = 0`, `gz = 0` produces `(8, 8)` (recursive trap) while
            // `gz = 1` produces `(5, 16)` (smaller `x`, matches first).
            (
                "t:tri_a",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:random_spread",
                        "spacing": 16, "separation": 4, "spread_type": "triangular",
                        "salt": 40,
                        "exclusion_zone": {"other_set": "t:tri_b", "chunk_count": 2}}}),
            ),
            (
                "t:tri_b",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:concentric_rings",
                        "distance": 32, "spread": 3, "count": 1, "preferred_biomes": [],
                        "exclusion_zone": {"other_set": "t:tri_a", "chunk_count": 2}}}),
            ),
            // ConcentricRings mutual recursion with unsorted ring order,
            // duplicate entries, an earlier candidate rejected by `min_distance`,
            // a middle candidate that matches, and a later recursive trap.
            (
                "t:ring_x_a",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:concentric_rings",
                        "distance": 32, "spread": 3, "count": 4, "preferred_biomes": [],
                        "horizon:min_distance_from_world_origin": 32,
                        "exclusion_zone": {"other_set": "t:ring_x_b", "chunk_count": 2}}}),
            ),
            (
                "t:ring_x_b",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:concentric_rings",
                        "distance": 32, "spread": 3, "count": 1, "preferred_biomes": [],
                        "exclusion_zone": {"other_set": "t:ring_x_a", "chunk_count": 2}}}),
            ),
            // ConcentricRings mutual recursion with equal `x` and unsorted `z`
            // through `horizon:exclusion_zone` (`their_zones: true`).
            (
                "t:ring_z_a",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                "placement": {"type": "minecraft:concentric_rings",
                    "distance": 32, "spread": 3, "count": 2, "preferred_biomes": [],
                    "horizon:exclusion_zone": {
                        "other_sets": ["t:ring_z_b"], "chunk_count": 2, "their_zones": true
                    }}}),
            ),
            (
                "t:ring_z_b",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                "placement": {"type": "minecraft:concentric_rings",
                    "distance": 32, "spread": 3, "count": 1, "preferred_biomes": [],
                    "horizon:exclusion_zone": {
                        "other_sets": ["t:ring_z_a"], "chunk_count": 2, "their_zones": true
                    }}}),
            ),
            // Public `is_structure_chunk` callers whose exclusion zones query
            // the recursive sets above.
            (
                "t:outer_spread",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:concentric_rings",
                        "distance": 32, "spread": 3, "count": 1, "preferred_biomes": [],
                        "exclusion_zone": {"other_set": "t:spread_a", "chunk_count": 6}}}),
            ),
            (
                "t:outer_ring",
                json!({"structures": [{"structure": "t:s", "weight": 1}],
                    "placement": {"type": "minecraft:concentric_rings",
                        "distance": 32, "spread": 3, "count": 1, "preferred_biomes": [],
                        "exclusion_zone": {"other_set": "t:ring_x_a", "chunk_count": 5}}}),
            ),
        ],
    );

    let set = |name: &str| r.sets.iter().find(|s| s.name == name).unwrap();
    // Pin the grid-sector candidates that invert `(gx, gz)` vs `(x, z)` order.
    assert_eq!(
        r.potential_chunk(set("t:spread_a"), 0, 0, 0),
        Some(ChunkPos::new(8, 11))
    );
    assert_eq!(
        r.potential_chunk(set("t:spread_a"), 0, 0, 16),
        Some(ChunkPos::new(5, 22))
    );
    assert_eq!(
        r.potential_chunk(set("t:spread_b"), 0, 0, 0),
        Some(ChunkPos::new(10, 11))
    );
    assert_eq!(
        r.potential_chunk(set("t:neg_a"), 0, -16, -16),
        Some(ChunkPos::new(-6, -6))
    );
    assert_eq!(
        r.potential_chunk(set("t:neg_a"), 0, -16, 0),
        Some(ChunkPos::new(-11, 4))
    );
    assert_eq!(
        r.potential_chunk(set("t:tri_a"), 0, 0, 0),
        Some(ChunkPos::new(8, 8))
    );
    assert_eq!(
        r.potential_chunk(set("t:tri_a"), 0, 0, 16),
        Some(ChunkPos::new(5, 16))
    );

    let mut rings = Rings::new();
    rings.insert("t:neg_b".to_owned(), vec![ChunkPos::new(-6, -6)]);
    rings.insert("t:tri_b".to_owned(), vec![ChunkPos::new(8, 8)]);
    rings.insert(
        "t:ring_x_a".to_owned(),
        vec![
            ChunkPos::new(10, 0),
            ChunkPos::new(5, 0),
            ChunkPos::new(0, 0),
            ChunkPos::new(5, 0),
        ],
    );
    rings.insert("t:ring_x_b".to_owned(), vec![ChunkPos::new(10, 0)]);
    rings.insert(
        "t:ring_z_a".to_owned(),
        vec![ChunkPos::new(0, 10), ChunkPos::new(0, 0)],
    );
    rings.insert("t:ring_z_b".to_owned(), vec![ChunkPos::new(0, 10)]);
    rings.insert("t:outer_spread".to_owned(), vec![ChunkPos::new(6, 16)]);
    rings.insert("t:outer_ring".to_owned(), vec![ChunkPos::new(5, 0)]);

    let brute_force = |name: &str, x: i32, z: i32, range: i32| {
        let other = set(name);
        (x - range..=x + range).any(|tx| {
            (z - range..=z + range).any(|tz| r.structure_chunk(other, 0, tx, tz, &rings, true))
        })
    };

    for (name, x, z, range) in [
        ("t:spread_a", 6, 16, 6),
        ("t:neg_a", -9, -1, 5),
        ("t:tri_a", 6, 12, 4),
        ("t:ring_x_a", 5, 0, 5),
        ("t:ring_z_a", 0, 5, 5),
    ] {
        assert!(
            r.has_start_in_range(name, 0, x, z, range, &rings, true),
            "{name} must stop at the earlier (x, z) match before reaching the recursive trap"
        );
        assert!(
            brute_force(name, x, z, range),
            "{name} brute-force (x, z) scan must agree"
        );
    }

    // End-to-end through `is_structure_chunk`: both outer sets are excluded
    // by the earlier `(x, z)` candidate without entering the recursive trap.
    assert!(!r.is_structure_chunk(set("t:outer_spread"), 0, 6, 16, &rings));
    assert!(!r.is_structure_chunk(set("t:outer_ring"), 0, 5, 0, &rings));
}
