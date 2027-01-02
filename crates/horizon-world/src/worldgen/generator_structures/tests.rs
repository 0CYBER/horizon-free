use super::*;
use crate::worldgen::structure::{
    Rotation, StateTransforms, mod_types::mod_structure_types, start::StructureKind,
};
use horizon_core::{bounding_box::BoundingBox, density::TerrainAdjustment, nbt::Tag};
/// A sibling's start cache keeps a bounded number of chunks however many it is asked for,
/// and a lookup of a chunk it still holds answers as before.
#[test]
fn a_bounded_start_cache_keeps_a_bounded_number_of_chunks() {
    let cache = StartCache::bounded(64 * 4, 64);
    for x in 0..4000 {
        let starts: Starts = Arc::new(Vec::new());
        cache.insert_first((x, x * 7 - 3), starts);
    }
    // Each shard holds a new and an old generation of at most 4 chunks.
    let (chunks, held) = cache.census();
    assert!(chunks <= 64 * 4 * 2, "{chunks} chunks");
    assert_eq!(held, 0);
    let last: Starts = Arc::new(Vec::new());
    let kept = cache.insert_first((3999, 3999 * 7 - 3), last);
    assert!(Arc::ptr_eq(
        &kept,
        &cache.get((3999, 3999 * 7 - 3)).unwrap()
    ));
    // The world's own cache is as large as it was.
    let world = StartCache::new();
    assert_eq!(
        world.shards[0].read().unwrap().cache_limit,
        START_CACHE_LIMIT / START_SHARDS
    );
    assert_eq!(
        world.shards[0].read().unwrap().held_limit,
        START_HELD_LIMIT / START_SHARDS
    );
}
use crate::heightmap::HeightmapType;
use crate::worldgen::anchor::WorldGenerationContext;
use crate::worldgen::structure::stronghold::{ring_positions, ring_searches};
use crate::worldgen::structure::{jigsaw::JigsawContext, start::NoiseColumnTarget};
use std::sync::mpsc;

#[test]
fn structure_biome_plain_lists_and_scalar_fields_keep_their_leniency() {
    struct Biomes;
    impl crate::holder_set::HolderLookup for Biomes {
        type Id = BiomeId;
        fn what(&self) -> &str {
            "biome"
        }
        fn entry(&self, id: &str) -> Result<Vec<BiomeId>, String> {
            Ok((id == "minecraft:plains")
                .then_some(BiomeId(0))
                .into_iter()
                .collect())
        }
        fn tag(&self, id: &str) -> Result<Vec<BiomeId>, String> {
            self.entry(id)
        }
        fn all(&self) -> Result<Vec<BiomeId>, String> {
            Ok(vec![BiomeId(0), BiomeId(1)])
        }
    }
    assert_eq!(
        biome_set(
            &Biomes,
            &serde_json::json!(["#minecraft:plains", false, 19, {}])
        )
        .unwrap(),
        BTreeSet::from([BiomeId(0)])
    );
    for value in [
        serde_json::json!(null),
        serde_json::json!(19),
        serde_json::json!(false),
    ] {
        assert!(biome_set(&Biomes, &value).unwrap().is_empty());
    }
    assert_eq!(
        biome_set(&Biomes, &serde_json::json!({"type":"neoforge:any"})).unwrap(),
        BTreeSet::from([BiomeId(0), BiomeId(1)])
    );
}

/// The old-chunk path (`StructureState::saved_starts_at`) and the saved-chunk path
/// (`read_saved_start`) are `StructureStart.loadStaticStart` for a monument too: both
/// drop the unreadable first child, anchor on the first readable `omb`, and rebuild
/// the same rooms from the seed. The 30-room expectation pinned from vanilla 26.3 is
/// in `monument`'s saved-monument test; this one drives both Horizon paths over the
/// same tag and compares the whole rebuilt building.
#[test]
fn old_chunk_and_saved_chunk_monuments_read_the_same_first_piece() {
    use crate::registry::BlockRegistry;
    use crate::worldgen::blending::SavedStart;

    let def = r#"{"type":"minecraft:ocean_monument"}"#.to_owned();
    let registry = StructureRegistry::new(
        &BTreeMap::from([("minecraft:monument".to_owned(), def)]),
        &BTreeMap::new(),
        BTreeMap::new(),
        &|_| Ok(BTreeSet::new()),
        mod_structure_types(),
    )
    .unwrap();
    let (mut tag, _) = horizon_core::nbt::parse_snbt(
        r#"{DataVersion:0,states:[
        {id:"minecraft:air"},{id:"minecraft:cave_air"},{id:"minecraft:void_air"},
        {id:"minecraft:water",properties:{level:"0"}},
        {id:"minecraft:prismarine"},
        {id:"minecraft:prismarine_bricks"},{id:"minecraft:dark_prismarine"},
        {id:"minecraft:sea_lantern"}],defaults:{
        "minecraft:air":0,"minecraft:cave_air":1,"minecraft:void_air":2,
        "minecraft:water":3,"minecraft:prismarine":4,
        "minecraft:prismarine_bricks":5,"minecraft:dark_prismarine":6,
        "minecraft:sea_lantern":7}}"#,
    )
    .unwrap();
    *tag.get_mut("DataVersion").unwrap() = Tag::Int(crate::DATA_VERSION);
    let blocks: &'static _ = Box::leak(Box::new(BlockRegistry::from_nbt(&tag).unwrap()));
    let resources = StructureResources::new(
        blocks,
        crate::worldgen::structure::StateTransforms::default(),
        std::path::Path::new("unused"),
        BTreeMap::new(),
        &BTreeMap::new(),
    );
    let bindings = FeatureBlockBindings::new(blocks, BTreeSet::new()).unwrap();
    let chunk = ChunkPos::new(-2, 3);
    let seed = 12345;
    let children = vec![
        Tag::compound([
            ("id", Tag::String("minecraft:future_room".into())),
            ("BB", Tag::IntArray(vec![0, 0, 0, 1, 1, 1])),
            ("O", Tag::Int(0)),
        ]),
        Tag::compound([
            ("id", Tag::String("minecraft:omb".into())),
            ("BB", Tag::IntArray(vec![100, 20, -300, 157, 42, -243])),
            ("O", Tag::Int(1)),
        ]),
        Tag::compound([
            ("id", Tag::String("minecraft:omb".into())),
            ("BB", Tag::IntArray(vec![400, 50, 400, 457, 72, 457])),
            ("O", Tag::Int(3)),
        ]),
    ];
    let saved = Tag::compound([
        ("id", Tag::String("minecraft:monument".into())),
        ("ChunkX", Tag::Int(chunk.x)),
        ("ChunkZ", Tag::Int(chunk.z)),
        ("references", Tag::Int(1)),
        ("Children", Tag::List(children.clone())),
    ]);
    let state = StructureState::of(StructureShared {
        registry,
        resources: Arc::new(resources),
        bindings,
        possible_sets: Vec::new(),
        by_step: vec![Vec::new(); crate::worldgen::structure::start::STEPS.len()],
        rings: Arc::new(OnceLock::new()),
        ring_seed: None,
        fixed_biome: false,
        ring_zone_reach: None,
        biome_names: crate::worldgen::structure_terrain::BiomeNames::new(&[]),
    });
    let mut context = SavedChunk(vec![SavedStart {
        name: "minecraft:monument".into(),
        bounds: None,
        pieces: children,
    }]);
    let old = state.saved_starts_at(&mut context, chunk);
    let new = read_saved_start(
        0,
        &state.registry.structures[0],
        chunk,
        &saved,
        seed,
        &state.resources,
        &state.bindings,
    )
    .expect("both paths load the first readable piece");
    assert_eq!(old.len(), 1);
    assert_eq!(old[0].bounding_box, new.bounding_box);
    assert_eq!(
        format!("{:?}", old[0].pieces[0]),
        format!("{:?}", new.pieces[0]),
        "the same anchor, orientation and regenerated rooms"
    );

    struct SavedChunk(Vec<SavedStart>);
    impl JigsawContext for SavedChunk {
        fn min_y(&self) -> i32 {
            -64
        }
        fn max_y(&self) -> i32 {
            320
        }
        fn base_height(&mut self, _x: i32, _z: i32, _kind: HeightmapType) -> i32 {
            63
        }
        fn column_has_valid_biome(&mut self, _x: i32, _z: i32, _min_y: i32, _max_y: i32) -> bool {
            true
        }
    }
    impl StartContext for SavedChunk {
        fn is_old_chunk(&self, _chunk: ChunkPos) -> bool {
            true
        }
        fn saved_starts(&self, _chunk: ChunkPos) -> Vec<SavedStart> {
            self.0.clone()
        }
        fn seed(&self) -> i64 {
            12345
        }
        fn sea_level(&self) -> i32 {
            63
        }
        fn base_column(&mut self, _x: i32, _z: i32, _kind: HeightmapType) -> Vec<bool> {
            unimplemented!("not on the monument path")
        }
        fn base_columns_by(
            &mut self,
            _x: i32,
            _z: i32,
            _count: usize,
            _kind: &dyn Fn(usize) -> HeightmapType,
        ) -> Vec<Vec<bool>> {
            unimplemented!("not on the monument path")
        }
        fn noise_column_into(&mut self, _x: i32, _z: i32, _column: &mut dyn NoiseColumnTarget) {
            unimplemented!("not on the monument path")
        }
        fn cold_enough_to_snow(&mut self, _biome: BiomeId, _pos: [i32; 3]) -> bool {
            unimplemented!("not on the monument path")
        }
        fn generation(&self) -> WorldGenerationContext {
            unimplemented!("not on the monument path")
        }
        fn noise_biome(&mut self, _quart: [i32; 3]) -> BiomeId {
            unimplemented!("not on the monument path")
        }
        fn noise_biomes(&mut self, _quarts: &[[i32; 3]]) -> Vec<BiomeId> {
            unimplemented!("not on the monument path")
        }
        fn set_valid_biomes(&mut self, _biomes: Option<&BTreeSet<BiomeId>>) {
            unimplemented!("not on the monument path")
        }
    }
}

use crate::worldgen::structure_terrain::Provider;

/// The seed [`Silent`] answers `NoStructures` for.
const SEED: i64 = 5_117_204_463;
struct Silent;
impl Provider for Silent {
    fn answer(&self, request: &Request<'_>) -> Answer {
        if request.seed() == SEED {
            Answer::NoStructures
        } else {
            Answer::Vanilla
        }
    }
}
struct Context(horizon_core::chunk_alias::LevelAlias);
impl JigsawContext for Context {
    fn min_y(&self) -> i32 {
        -64
    }
    fn max_y(&self) -> i32 {
        320
    }
    fn base_height(&mut self, _: i32, _: i32, _: HeightmapType) -> i32 {
        63
    }
    fn column_has_valid_biome(&mut self, _: i32, _: i32, _: i32, _: i32) -> bool {
        true
    }
}
impl StartContext for Context {
    fn alias(&self) -> horizon_core::chunk_alias::LevelAlias {
        self.0.clone()
    }
    fn seed(&self) -> i64 {
        SEED
    }
    fn sea_level(&self) -> i32 {
        63
    }
    fn base_column(&mut self, _: i32, _: i32, _: HeightmapType) -> Vec<bool> {
        unimplemented!("no start is built")
    }
    fn base_columns_by(
        &mut self,
        _: i32,
        _: i32,
        _: usize,
        _: &dyn Fn(usize) -> HeightmapType,
    ) -> Vec<Vec<bool>> {
        unimplemented!("no start is built")
    }
    fn noise_column_into(&mut self, _: i32, _: i32, _: &mut dyn NoiseColumnTarget) {
        unimplemented!("no start is built")
    }
    fn cold_enough_to_snow(&mut self, _: BiomeId, _: [i32; 3]) -> bool {
        unimplemented!("no start is built")
    }
    fn generation(&self) -> WorldGenerationContext {
        WorldGenerationContext::new(-64, 384, 63)
    }
    fn noise_biome(&mut self, _: [i32; 3]) -> BiomeId {
        unimplemented!("no start is built")
    }
    fn noise_biomes(&mut self, _: &[[i32; 3]]) -> Vec<BiomeId> {
        unimplemented!("no start is built")
    }
    fn set_valid_biomes(&mut self, _: Option<&BTreeSet<BiomeId>>) {}
}

/// A monument saved at `saved_chunk`, its piece at blocks 100..=157, -300..=-243: with
/// [`Silent`] registered, saved starts are the only ones built.
fn saved_monument(saved_chunk: ChunkPos) -> StructureState {
    use crate::registry::BlockRegistry;

    let def = r#"{"type":"minecraft:ocean_monument"}"#.to_owned();
    let registry = StructureRegistry::new(
        &BTreeMap::from([("minecraft:monument".to_owned(), def)]),
        &BTreeMap::new(),
        BTreeMap::new(),
        &|_| Ok(BTreeSet::new()),
        mod_structure_types(),
    )
    .unwrap();
    let (mut tag, _) = horizon_core::nbt::parse_snbt(
        r#"{DataVersion:0,states:[{id:"minecraft:air"},{id:"minecraft:cave_air"},
        {id:"minecraft:void_air"},{id:"minecraft:water",properties:{level:"0"}},
        {id:"minecraft:prismarine"},{id:"minecraft:prismarine_bricks"},
        {id:"minecraft:dark_prismarine"},{id:"minecraft:sea_lantern"}],defaults:{
        "minecraft:air":0,"minecraft:cave_air":1,"minecraft:void_air":2,
        "minecraft:water":3,"minecraft:prismarine":4,
        "minecraft:prismarine_bricks":5,"minecraft:dark_prismarine":6,
        "minecraft:sea_lantern":7}}"#,
    )
    .unwrap();
    *tag.get_mut("DataVersion").unwrap() = Tag::Int(crate::DATA_VERSION);
    let blocks: &'static _ = Box::leak(Box::new(BlockRegistry::from_nbt(&tag).unwrap()));
    let resources = StructureResources::new(
        blocks,
        StateTransforms::default(),
        std::path::Path::new("unused"),
        BTreeMap::new(),
        &BTreeMap::new(),
    );
    let bindings = FeatureBlockBindings::new(blocks, BTreeSet::new()).unwrap();
    let monument = Tag::compound([
        ("id", Tag::String("minecraft:monument".into())),
        ("ChunkX", Tag::Int(saved_chunk.x)),
        ("ChunkZ", Tag::Int(saved_chunk.z)),
        ("references", Tag::Int(1)),
        (
            "Children",
            Tag::List(vec![Tag::compound([
                ("id", Tag::String("minecraft:omb".into())),
                ("BB", Tag::IntArray(vec![100, 20, -300, 157, 42, -243])),
                ("O", Tag::Int(1)),
            ])]),
        ),
    ]);
    let Tag::Compound(on_disk) = Tag::compound([("minecraft:monument", monument)]) else {
        unreachable!()
    };
    let state = StructureState::of(StructureShared {
        registry,
        resources: Arc::new(resources),
        bindings,
        possible_sets: Vec::new(),
        by_step: vec![Vec::new(); crate::worldgen::structure::start::STEPS.len()],
        rings: Arc::new(OnceLock::new()),
        ring_seed: None,
        fixed_biome: false,
        ring_zone_reach: None,
        biome_names: crate::worldgen::structure_terrain::BiomeNames::new(&[]),
    });
    state.set_saved_starts(Arc::new(move |chunk| {
        (chunk == saved_chunk).then(|| on_disk.clone())
    }));
    state
}

/// A provider that starts answering `NoStructures` (a mod update, a changed setting) leaves
/// the starts a chunk already saved alone: the neighbours still get the pieces that reach
/// into it. A chunk with none saved gets no start.
#[test]
fn no_structures_keeps_the_starts_a_chunk_saved() {
    use crate::worldgen::structure_terrain::{register, unregister};
    let (saved_chunk, empty_chunk) = (ChunkPos::new(-2, 3), ChunkPos::new(5, 5));
    let state = saved_monument(saved_chunk);
    let mut context = Context(Default::default());
    register("test:silent-over-saved-starts", Arc::new(Silent));
    let kept = state.build_starts(&mut context, saved_chunk, true).unwrap();
    let none = state.build_starts(&mut context, empty_chunk, true).unwrap();
    unregister("test:silent-over-saved-starts");
    assert_eq!(kept.len(), 1, "the saved monument survives NoStructures");
    assert_eq!(kept[0].name, "minecraft:monument");
    assert!(none.is_empty(), "a chunk with nothing saved gets no start");
}

/// With a chunk alias only stored chunks own starts: the monument saved at chunk (6, -18)
/// reaches chunk (7, -17) while X repeats every 16 chunks, and is no start at all while X
/// repeats every 4 (chunk 6 is then an alias of chunk 2).
#[test]
fn with_a_chunk_alias_only_stored_chunks_own_starts() {
    use crate::worldgen::structure_terrain::{register, unregister};
    use horizon_core::chunk_alias::{LevelAlias, RepeatX};
    let state = saved_monument(ChunkPos::new(6, -18));
    let at = |period| {
        let mut context = Context(LevelAlias::new(Some(Arc::new(RepeatX(period)))));
        state.references(&mut context, ChunkPos::new(7, -17)).len()
    };
    register("test:silent-with-a-chunk-alias", Arc::new(Silent));
    let (stored, aliased) = (at(16), at(4));
    unregister("test:silent-with-a-chunk-alias");
    assert_eq!(stored, 1);
    assert_eq!(aliased, 0);
}

fn default_blocks(names: &[&str]) -> &'static crate::registry::BlockRegistry {
    Box::leak(Box::new(
        crate::registry::BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            (
                "states",
                Tag::List(
                    names
                        .iter()
                        .map(|n| Tag::compound([("id", Tag::String((*n).into()))]))
                        .collect(),
                ),
            ),
            (
                "defaults",
                Tag::Compound(
                    names
                        .iter()
                        .enumerate()
                        .map(|(i, n)| ((*n).into(), Tag::Int(i as i32)))
                        .collect(),
                ),
            ),
        ]))
        .unwrap(),
    ))
}

#[test]
fn a_new_start_keeps_no_slack_in_its_piece_lists() {
    use crate::worldgen::structure::jigsaw::{Junction, PoolElement, Projection};
    let def = StructureDef {
        name: "test:jigsaw".into(),
        kind: StructureKind::Unsupported("test".into()),
        biomes: BTreeSet::new(),
        step: 0,
        terrain: TerrainAdjustment::None,
        enhanced_terrain: None,
    };
    let mut junctions = Vec::with_capacity(16);
    junctions.push(Junction {
        source_x: 0,
        source_ground_y: 64,
        source_z: 0,
        delta_y: 0,
        dest_projection: Projection::Rigid,
    });
    let mut pieces = Vec::with_capacity(64);
    pieces.push(Piece::from(PoolPiece {
        element: Arc::new(PoolElement::Feature {
            feature: "test:tree".into(),
            projection: Projection::Rigid,
            corner_constraint: None,
        }),
        position: [0, 64, 0],
        ground_level_delta: 1,
        rotation: Rotation::None,
        bounding_box: BoundingBox::new([0, 64, 0], [4, 70, 4]),
        junctions,
        waterlogging: false,
    }));
    let start = StructureStart::new(0, &def, ChunkPos::new(0, 0), pieces);
    assert_eq!(start.pieces.capacity(), 1);
    let Piece::Pool(piece) = &start.pieces[0] else {
        panic!("a pool piece")
    };
    assert_eq!(piece.junctions.capacity(), 1);
}

#[test]
fn saved_jigsaw_round_trip_and_whole_start_fallback() {
    use crate::worldgen::structure::jigsaw::{Junction, PoolElement, Projection};
    let names = ["minecraft:air", "minecraft:cave_air", "minecraft:void_air"];
    let registry = default_blocks(&names);
    let transforms = StateTransforms::from_json(r#"{"rotate":[[0,0,0],[1,1,1],[2,2,2]],"mirror":[[0,0],[1,1],[2,2]],"full_block":[false,false,false]}"#, 3).unwrap();
    let resources = StructureResources::new(
        registry,
        transforms,
        std::path::Path::new("unused"),
        BTreeMap::new(),
        &BTreeMap::new(),
    );
    let bindings = FeatureBlockBindings::new(registry, BTreeSet::new()).unwrap();
    let def = StructureDef {
        name: "test:jigsaw".into(),
        kind: StructureKind::Unsupported("test".into()),
        biomes: BTreeSet::new(),
        step: 0,
        terrain: TerrainAdjustment::BeardThin,
        enhanced_terrain: None,
    };
    let chunk = ChunkPos::new(-2, 3);
    let pieces = Rotation::ALL
        .into_iter()
        .enumerate()
        .map(|(i, rotation)| {
            Piece::from(PoolPiece {
                element: Arc::new(PoolElement::Feature {
                    feature: "test:tree".into(),
                    projection: Projection::TerrainMatching,
                    corner_constraint: None,
                }),
                position: [-32 + i as i32, 60, 48],
                ground_level_delta: i as i32 - 2,
                rotation,
                bounding_box: BoundingBox::new([-32, 60, 48], [-20, 75, 62]),
                junctions: vec![Junction {
                    source_x: -28,
                    source_ground_y: 61,
                    source_z: 50,
                    delta_y: -3,
                    dest_projection: Projection::Rigid,
                }],
                waterlogging: i % 2 == 0,
            })
        })
        .collect();
    let mut original = StructureStart::new(7, &def, chunk, pieces);
    original.references = 3;
    let tag = original.save().unwrap();
    let read = |tag: &Tag| read_saved_start(7, &def, chunk, tag, 1234, &resources, &bindings);
    let loaded = read(&tag).expect("complete jigsaw start");
    assert_eq!(loaded.save(), Some(tag.clone()));
    assert_eq!(
        format!("{loaded:?}"),
        format!("{original:?}"),
        "every runtime field"
    );
    for id in [
        "nvi",
        "minecraft:pcp",
        "minecraft:bastionremnant",
        "minecraft:runtime",
        "jigsaw",
    ] {
        let mut legacy = tag.clone();
        let Tag::Compound(start) = &mut legacy else {
            unreachable!()
        };
        let Some(Tag::List(children)) = start.get_mut(&"Children".into()) else {
            unreachable!()
        };
        let Tag::Compound(piece) = &mut children[0] else {
            unreachable!()
        };
        piece.insert("id".into(), Tag::String(id.into()));
        assert_eq!(read(&legacy).unwrap().save(), Some(tag.clone()));
    }
    for (key, value) in [
        ("id", Tag::String("minecraft:not_a_piece".into())),
        ("rotation", Tag::String("broken".into())),
        ("O", Tag::Int(2)),
        ("GD", Tag::Int(1)),
    ] {
        let mut broken = tag.clone();
        let Tag::Compound(start) = &mut broken else {
            unreachable!()
        };
        let Some(Tag::List(children)) = start.get_mut(&"Children".into()) else {
            unreachable!()
        };
        let Tag::Compound(piece) = &mut children[1] else {
            unreachable!()
        };
        piece.insert(key.into(), value);
        assert!(
            read(&broken).is_none(),
            "fallback for the entire start: {key}"
        );
    }
    assert!(read(&Tag::compound([("id", Tag::String("INVALID".into()))])).is_none());
}

/// The saved pieces of a desert pyramid, a jungle temple and a buried
/// treasure read back with their state instead of leaving the whole start
/// to the generator's rebuild.
#[test]
fn saved_scattered_pieces_and_a_buried_treasure_load_with_their_state() {
    use crate::worldgen::structure::saved_legacy;
    let names = ["minecraft:air", "minecraft:cave_air", "minecraft:void_air"];
    let registry = default_blocks(&names);
    let transforms = StateTransforms::from_json(
        r#"{"rotate":[[0,0,0],[1,1,1],[2,2,2]],"mirror":[[0,0],[1,1],[2,2]],"full_block":[false,false,false]}"#,
        3,
    )
    .unwrap();
    let resources = StructureResources::new(
        registry,
        transforms,
        std::path::Path::new("unused"),
        BTreeMap::new(),
        &BTreeMap::new(),
    );
    let bindings = FeatureBlockBindings::new(registry, BTreeSet::new()).unwrap();
    let def = StructureDef {
        name: "test:saved-pieces".into(),
        kind: StructureKind::Unsupported("test".into()),
        biomes: BTreeSet::new(),
        step: 0,
        terrain: TerrainAdjustment::None,
        enhanced_terrain: None,
    };
    let piece = |id: &str, at: [i32; 3], extra: Vec<(&str, Tag)>| {
        let mut entries = vec![
            ("id", Tag::String(id.into())),
            (
                "BB",
                Tag::IntArray(vec![at[0], at[1], at[2], at[0], at[1], at[2]]),
            ),
            ("O", Tag::Int(-1)),
            ("GD", Tag::Int(0)),
        ];
        entries.extend(extra);
        Tag::compound(entries)
    };
    let tedp = piece(
        "minecraft:tedp",
        [3, 64, 5],
        vec![
            ("Width", Tag::Int(21)),
            ("Height", Tag::Int(15)),
            ("Depth", Tag::Int(21)),
            ("HPos", Tag::Int(62)),
            ("hasPlacedChest0", Tag::Byte(1)),
            ("hasPlacedChest1", Tag::Byte(0)),
            ("hasPlacedChest2", Tag::Byte(0)),
            ("hasPlacedChest3", Tag::Byte(1)),
        ],
    );
    let tejp = piece(
        "minecraft:tejp",
        [40, 64, 5],
        vec![
            ("Width", Tag::Int(12)),
            ("Height", Tag::Int(10)),
            ("Depth", Tag::Int(15)),
            ("HPos", Tag::Int(61)),
            ("placedMainChest", Tag::Byte(1)),
            ("placedHiddenChest", Tag::Byte(0)),
            ("placedTrap1", Tag::Byte(0)),
            ("placedTrap2", Tag::Byte(1)),
        ],
    );
    let btp = piece("minecraft:btp", [80, 40, 5], vec![]);
    for (id, tag) in [("tedp", &tedp), ("tejp", &tejp), ("btp", &btp)] {
        let piece = saved_legacy::read(id, tag, &def)
            .unwrap_or_else(|| panic!("{id} binds its tag constructor"));
        let Tag::Compound(compound) = tag else {
            unreachable!()
        };
        assert_eq!(piece.save(), Some(compound.clone()), "{id}");
    }
    // The same tags inside a saved start now give pieces instead of the
    // generator's rebuild (or an empty start).
    let start = Tag::compound([
        ("id", Tag::String(def.name.as_str().into())),
        ("ChunkX", Tag::Int(0)),
        ("ChunkZ", Tag::Int(0)),
        ("BB", Tag::IntArray(vec![0, 30, 0, 90, 70, 20])),
        ("Children", Tag::List(vec![tedp.clone(), tejp, btp])),
    ]);
    let loaded = read_saved_start(
        0,
        &def,
        ChunkPos::new(0, 0),
        &start,
        1234,
        &resources,
        &bindings,
    )
    .expect("the saved pieces load");
    assert_eq!(loaded.pieces.len(), 3);
    let Tag::Compound(tedp) = tedp else {
        unreachable!()
    };
    assert_eq!(loaded.pieces[0].save(), Some(tedp));
}

/// A template piece a save wrote (the shipwreck and ocean ruin families write
/// these) loads an old chunk's start with the same `saved_templates::read`
/// a newly loaded start uses, instead of leaving the whole start to the
/// generator's rebuild.
#[test]
fn an_old_chunks_saved_template_pieces_load_with_their_state() {
    use crate::worldgen::structure::{
        legacy::LegacyPiece,
        ocean_ruin::{self, OceanRuinConfig},
        simple::shipwreck_piece,
    };
    use horizon_core::random::XoroshiroRandom;
    let names = [
        "minecraft:air",
        "minecraft:cave_air",
        "minecraft:void_air",
        "minecraft:structure_block",
        "minecraft:sand",
        "minecraft:suspicious_sand",
        "minecraft:gravel",
        "minecraft:suspicious_gravel",
    ];
    let registry = default_blocks(&names);
    let resources = StructureResources::new(
        registry,
        StateTransforms::default(),
        std::path::Path::new("unused"),
        BTreeMap::new(),
        &BTreeMap::new(),
    );
    let bindings = FeatureBlockBindings::new(registry, BTreeSet::new()).unwrap();
    let def = |name: &str, kind| StructureDef {
        name: name.into(),
        kind,
        biomes: BTreeSet::new(),
        step: 0,
        terrain: TerrainAdjustment::None,
        enhanced_terrain: None,
    };
    let mut random = XoroshiroRandom::new(1234);
    let wreck = shipwreck_piece(
        &resources,
        [16, 60, 32],
        Rotation::Clockwise90,
        &mut random,
        true,
    )
    .expect("a beached shipwreck");
    let tag = Tag::Compound(wreck.save().expect("a savable shipwreck"));
    let loaded = StructureState::saved_piece(
        &tag,
        &def(
            "minecraft:shipwreck",
            StructureKind::Shipwreck { beached: true },
        ),
        &resources,
        &bindings,
    )
    .expect("the saved shipwreck loads instead of regenerating");
    assert_eq!(loaded.save(), wreck.save());
    assert_eq!(
        format!("{loaded:?}"),
        format!("{:?}", Piece::Legacy(Box::new(wreck)))
    );

    let config = OceanRuinConfig {
        warm: true,
        large_probability: 0.0,
        cluster_probability: 0.0,
    };
    let ruin = ocean_ruin::pieces(
        &resources,
        &bindings,
        [40, 45, 32],
        Rotation::None,
        &mut random,
        &config,
    )
    .expect("a warm ocean ruin")
    .remove(0);
    let tag = Tag::Compound(ruin.save().expect("a savable ocean ruin"));
    let loaded = StructureState::saved_piece(
        &tag,
        &def(
            "minecraft:ocean_ruin",
            StructureKind::OceanRuin {
                warm: true,
                large: 0.0,
                cluster: 0.0,
            },
        ),
        &resources,
        &bindings,
    )
    .expect("the saved ocean ruin loads instead of regenerating");
    assert_eq!(loaded.save(), ruin.save());
}

/// `PiecesContainer.load` reads a piece whose id is one of the four names an
/// older save wrote for a jigsaw piece as a jigsaw piece (its `RENAMES`
/// table); any other piece id keeps the start on the generator's rebuild.
#[test]
fn an_old_saves_jigsaw_piece_ids_are_read_as_jigsaw() {
    let piece = |id: &str| {
        horizon_core::nbt::Tag::compound([
            ("id", horizon_core::nbt::Tag::String(id.into())),
            ("PosX", horizon_core::nbt::Tag::Int(16)),
        ])
    };
    for id in [
        "minecraft:nvi",
        "minecraft:pcp",
        "minecraft:bastionremnant",
        "minecraft:runtime",
        "nvi",
    ] {
        assert_eq!(
            saved_piece_id(&piece(id)),
            Some("minecraft:jigsaw"),
            "{id} is a renamed jigsaw piece"
        );
    }
    assert_eq!(
        saved_piece_id(&piece("minecraft:jigsaw")),
        Some("minecraft:jigsaw")
    );
    // The monument, stronghold and jungle temple pieces are their own types: a
    // pool piece's reader would not decode them.
    for id in ["minecraft:OMB", "minecraft:SHCC", "minecraft:TeJP"] {
        assert_eq!(saved_piece_id(&piece(id)), None, "{id} is not a pool piece");
    }
    // No id, or not a compound at all: nothing to read.
    assert_eq!(
        saved_piece_id(&horizon_core::nbt::Tag::compound([(
            "PosX",
            horizon_core::nbt::Tag::Int(16)
        )])),
        None
    );
    assert_eq!(saved_piece_id(&horizon_core::nbt::Tag::Int(1)), None);
}

include!("tests_rings.rs");
