//! Sapling growth, bone meal and templates through live feature placement.
//! Needs the prepared client resources and worldgen bundle (skipped when
//! absent).
use super::*;
use crate::{chunk::BlockState, worldgen::generator::GeneratorData, worldgen::live::LiveFeatures};
use std::{collections::HashMap, path::PathBuf, sync::OnceLock};

struct Fixture {
    registry: &'static BlockRegistry,
    behaviours: Behaviours,
}

fn fixture() -> Option<&'static Fixture> {
    static FIXTURE: OnceLock<Option<Fixture>> = OnceLock::new();
    FIXTURE
        .get_or_init(|| {
            let root = std::env::var_os("HORIZON_RESOURCES")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                        .join("../../.local/horizon-client")
                        .join(horizon_core::VANILLA_VERSION)
                });
            // Trees need the feature block-behaviour exports in the worldgen bundle.
            if !root.join("block-behaviours.json").exists()
                || !root.join("worldgen/blocks/block-properties.nbt").exists()
            {
                eprintln!("skipping growth tests: no resources at {}", root.display());
                return None;
            }
            let registry: &'static BlockRegistry =
                Box::leak(Box::new(data::load_registry(&root).expect("registry")));
            let behaviours = Behaviours::load(registry, &root).expect("behaviours");
            let data =
                GeneratorData::load(&root.join("worldgen"), registry).expect("worldgen data");
            let features = LiveFeatures::new(&data)
                .expect("features")
                .expect("feature bundle");
            behaviours.set_live_features(Arc::new(features));
            Some(Fixture {
                registry,
                behaviours,
            })
        })
        .as_ref()
}

struct Level {
    blocks: HashMap<BlockPos, BlockStateId>,
    air: BlockStateId,
    random: LegacyRandom,
    events: Vec<LevelEvent>,
    biome: &'static str,
    dimension: Dimension,
    world_seed: i64,
    day: i64,
    block_entities: Vec<(BlockPos, horizon_core::nbt::Compound)>,
    watch: Option<BlockPos>,
    on_place: Vec<(BlockPos, BlockStateId, bool)>,
    neighbor_states: Vec<BlockStateId>,
    refuse_write: Option<BlockPos>,
    /// What a mod's `BlockGrowFeatureEvent` grows when vanilla has no feature.
    supplied: Option<&'static str>,
    /// A mod's `CropGrowEvent.Pre` answer (`None`: `DEFAULT`).
    crop: Option<bool>,
    /// What the crop hooks heard: Pre's position and vanilla answer, Post's
    /// position and original state.
    crop_asked: Vec<(BlockPos, bool)>,
    crop_grown: Vec<(BlockPos, BlockStateId)>,
    /// A data pack's environment stack, sampled for `EYEBLOSSOM_OPEN` where set.
    eyeblossom_system: Option<crate::environment_system::System>,
}
impl crate::level::BlockEntityNeighbors for Level {}
impl LevelAccess for Level {
    fn day_time(&self) -> i64 {
        self.day
    }
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.blocks.get(&pos).copied().unwrap_or(self.air)
    }
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
        if self.refuse_write == Some(pos) {
            return None;
        }
        Some(self.blocks.insert(pos, state).unwrap_or(self.air))
    }
    fn is_loaded(&self, _pos: BlockPos) -> bool {
        true
    }
    fn random(&mut self) -> &mut LegacyRandom {
        &mut self.random
    }
    fn game_time(&self) -> i64 {
        0
    }
    fn emit(&mut self, event: LevelEvent) {
        self.events.push(event);
    }
    fn biome_name(&self, _pos: BlockPos) -> Option<&str> {
        Some(self.biome)
    }
    fn dimension(&self) -> Dimension {
        self.dimension
    }
    fn world_seed(&self) -> i64 {
        self.world_seed
    }
    fn load_block_entity(&mut self, pos: BlockPos, nbt: horizon_core::nbt::Compound) {
        self.block_entities.push((pos, nbt));
    }
    fn before_on_place(
        &mut self,
        _: &mut Ticks,
        pos: BlockPos,
        _: &mut BlockStateId,
        _: BlockStateId,
        _: bool,
        _: &mut bool,
    ) {
        if let Some(watch) = self.watch {
            let loaded = self.block_entities.iter().any(|(at, _)| *at == watch);
            self.on_place.push((pos, self.block_state(watch), loaded));
        }
    }
    fn observe_neighbor_changed(
        &mut self,
        _: &mut Ticks,
        pos: BlockPos,
        state: BlockStateId,
        _: BlockId,
        _: bool,
    ) -> bool {
        if self.watch == Some(pos) {
            self.neighbor_states.push(state);
        }
        false
    }
    fn block_grow_feature<'a>(
        &mut self,
        _pos: BlockPos,
        feature: Option<&'a str>,
    ) -> Option<std::borrow::Cow<'a, str>> {
        feature.or(self.supplied).map(std::borrow::Cow::Borrowed)
    }
    fn crop_grow_pre(&mut self, pos: BlockPos, _state: BlockStateId, vanilla: bool) -> bool {
        self.crop_asked.push((pos, vanilla));
        self.crop.unwrap_or(vanilla)
    }
    fn crop_grow_post(&mut self, pos: BlockPos, original: BlockStateId) {
        self.crop_grown.push((pos, original));
    }
    fn eyeblossom_open(&self, _pos: BlockPos) -> Option<bool> {
        let Some(system) = self.eyeblossom_system.as_ref() else {
            return super::eyeblossom_open_window(self.dimension_type(), self.day);
        };
        let attribute = crate::environment_attributes::attribute("gameplay/eyeblossom_open")?;
        let day = self.day;
        let conditions = crate::environment_system::Conditions {
            rain: 0.0,
            thunder: 0.0,
            blend: None,
            biome: &|_| None,
            clock: &|_| day,
            post_blend: None,
            post_biome: None,
        };
        match system.value(attribute, &conditions) {
            Some(crate::environment_attributes::Value::TriState(state)) => state.as_bool(),
            _ => None,
        }
    }
}

struct World {
    f: &'static Fixture,
    level: Level,
    ticks: Ticks,
}
impl World {
    fn new(f: &'static Fixture, seed: i64) -> Self {
        let mut ticks = Ticks::new(0);
        for x in -4..4 {
            for z in -4..4 {
                ticks.add_empty_chunk(ChunkPos::new(x, z)).unwrap();
            }
        }
        Self {
            level: Level {
                blocks: HashMap::new(),
                air: f.behaviours.air(),
                random: LegacyRandom::new(seed),
                events: Vec::new(),
                biome: "minecraft:plains",
                dimension: Dimension::Overworld,
                world_seed: 0,
                day: 6000,
                block_entities: Vec::new(),
                watch: None,
                on_place: Vec::new(),
                neighbor_states: Vec::new(),
                refuse_write: None,
                supplied: None,
                crop: None,
                crop_asked: Vec::new(),
                crop_grown: Vec::new(),
                eyeblossom_system: None,
            },
            f,
            ticks,
        }
    }
    fn id(&self, name: &str, props: &[(&str, &str)]) -> BlockStateId {
        let state = BlockState {
            name: format!("minecraft:{name}"),
            properties: props
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        self.f
            .registry
            .resolve(&state)
            .unwrap_or_else(|_| panic!("unknown state {name} {props:?}"))
    }
    fn floor(&mut self, name: &str, radius: i32) {
        let state = self.id(name, &[]);
        let stone = self.id("stone", &[]);
        for x in -radius..=radius {
            for z in -radius..=radius {
                self.level.blocks.insert(BlockPos::new(x, 63, z), state);
                self.level.blocks.insert(BlockPos::new(x, 62, z), stone);
            }
        }
    }
    fn put(&mut self, pos: BlockPos, state: BlockStateId) {
        self.level.blocks.insert(pos, state);
    }
    fn name(&self, pos: BlockPos) -> String {
        let state = self.level.block_state(pos);
        self.f.registry.state(state).unwrap().name.clone()
    }
    fn bone_meal(&mut self, pos: BlockPos) -> bool {
        self.f.behaviours.use_bone_meal(
            &mut self.level,
            &mut self.ticks,
            pos,
            Direction::Up,
            None,
            None,
        )
    }
    fn count(&self, suffix: &str) -> usize {
        self.level
            .blocks
            .values()
            .filter(|&&s| self.f.registry.state(s).unwrap().name.ends_with(suffix))
            .count()
    }
}

fn grow(sapling: &str, soil: &str, positions: &[(i32, i32)], log: &str) {
    let Some(f) = fixture() else { return };
    let mut grown = 0;
    for seed in 0..6 {
        let mut w = World::new(f, seed);
        w.floor(soil, 12);
        let state = w.id(sapling, &[]);
        for &(x, z) in positions {
            w.put(BlockPos::new(x, 64, z), state);
        }
        let origin = BlockPos::new(0, 64, 0);
        let mut uses = 0;
        while w.name(origin) == format!("minecraft:{sapling}") && uses < 64 {
            assert!(w.bone_meal(origin), "{sapling} is a bone meal target");
            uses += 1;
        }
        if w.count(log) > 0 {
            grown += 1;
            assert_eq!(
                w.name(origin),
                format!("minecraft:{log}"),
                "{sapling} trunk at origin"
            );
        }
    }
    assert!(grown >= 5, "{sapling}: grew {grown} of 6 times");
}

#[test]
fn oak_sapling_grows_with_bone_meal() {
    grow("oak_sapling", "grass_block", &[(0, 0)], "oak_log");
}
#[test]
fn a_tree_with_bees_fills_its_nest() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 3);
    w.floor("grass_block", 12);
    let origin = BlockPos::new(0, 64, 0);
    let placed = f.behaviours.place_feature(
        &mut w.level,
        &mut w.ticks,
        "minecraft:fancy_oak_bees",
        origin,
    );
    assert_eq!(placed.map(|p| p.0), Some(true));
    assert_eq!(w.count("bee_nest"), 1);
    let [(at, nbt)] = &w.level.block_entities[..] else {
        panic!("one block entity: {:?}", w.level.block_entities);
    };
    assert_eq!(w.name(*at), "minecraft:bee_nest");
    let Some(horizon_core::nbt::Tag::List(bees)) = nbt.get(&"bees".into()) else {
        panic!("bees: {nbt:?}");
    };
    assert!(
        (2..=3).contains(&bees.len()),
        "BeehiveDecorator stores 2 or 3 bees"
    );
}
#[test]
fn single_saplings_grow() {
    grow("birch_sapling", "dirt", &[(0, 0)], "birch_log");
    grow("spruce_sapling", "dirt", &[(0, 0)], "spruce_log");
    grow("jungle_sapling", "dirt", &[(0, 0)], "jungle_log");
    grow("acacia_sapling", "dirt", &[(0, 0)], "acacia_log");
    grow("cherry_sapling", "grass_block", &[(0, 0)], "cherry_log");
    grow("poplar_sapling", "grass_block", &[(0, 0)], "poplar_log");
}
#[test]
fn two_by_two_saplings_grow() {
    let square = [(0, 0), (1, 0), (0, 1), (1, 1)];
    grow("dark_oak_sapling", "grass_block", &square, "dark_oak_log");
    grow("pale_oak_sapling", "grass_block", &square, "pale_oak_log");
    grow("spruce_sapling", "podzol", &square, "spruce_log");
    grow("jungle_sapling", "grass_block", &square, "jungle_log");
}
#[test]
fn lone_dark_oak_sapling_cannot_grow() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 1);
    w.floor("grass_block", 4);
    let sapling = w.id("dark_oak_sapling", &[]);
    w.put(BlockPos::new(0, 64, 0), sapling);
    assert!(!w.bone_meal(BlockPos::new(0, 64, 0)));
}
/// `BlockGrowFeatureEvent`'s feature is nullable: a lone dark oak sapling's
/// random tick reaches `TreeGrower.growTree` with no feature, the event still
/// asks, and a feature a mod supplies grows. With none supplied it stays.
#[test]
fn lone_dark_oak_sapling_grows_only_a_feature_a_mod_supplies() {
    let Some(f) = fixture() else { return };
    for supplied in [None, Some("minecraft:oak")] {
        let mut w = World::new(f, 3);
        w.level.supplied = supplied;
        w.floor("grass_block", 8);
        let pos = BlockPos::new(0, 64, 0);
        let sapling = w.id("dark_oak_sapling", &[]);
        w.put(pos, sapling);
        for _ in 0..2000 {
            if w.name(pos) != "minecraft:dark_oak_sapling" {
                break;
            }
            f.behaviours.random_tick(&mut w.level, &mut w.ticks, pos);
        }
        let expected = if supplied.is_some() {
            "minecraft:oak_log"
        } else {
            "minecraft:dark_oak_sapling"
        };
        assert_eq!(w.name(pos), expected);
    }
}
#[test]
fn bone_meal_on_a_client_succeeds_only_where_its_level_can_tell() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 1);
    w.floor("grass_block", 4);
    let sapling = w.id("oak_sapling", &[]);
    w.put(BlockPos::new(0, 64, 0), sapling);
    w.put(BlockPos::new(1, 64, 0), w.id("wheat", &[("age", "0")]));
    w.put(BlockPos::new(2, 64, 0), w.id("wheat", &[("age", "7")]));
    w.put(BlockPos::new(3, 64, 0), w.id("water", &[("level", "0")]));
    let before = w.level.blocks.clone();
    let mut client = |pos| {
        f.behaviours
            .bone_meal_succeeds_on_client(&mut w.level, pos, Direction::Up, None, None)
    };
    // SaplingBlock.isValidBonemealTarget needs a ServerLevel: the client passes.
    assert!(!client(BlockPos::new(0, 64, 0)));
    // CropBlock: below its max age.
    assert!(client(BlockPos::new(1, 64, 0)));
    assert!(!client(BlockPos::new(2, 64, 0)));
    // GrassBlock with air above; under water, growWaterPlant above its top face.
    assert!(client(BlockPos::new(-1, 63, 0)));
    assert!(client(BlockPos::new(3, 63, 0)));
    assert!(!client(BlockPos::new(-1, 62, 0)));
    assert_eq!(w.level.blocks, before, "nothing grows on a client");
    assert!(w.level.events.is_empty());
    // The server's growCrop takes the sapling.
    assert!(w.bone_meal(BlockPos::new(0, 64, 0)));
}
/// A mod block answers vanilla's three `BonemealableBlock` questions itself,
/// ahead of the `BonemealableBlock` its template would give it, and the meal
/// is used up with the growth particles and sound as vanilla's are.
#[test]
fn bone_meal_answers_a_mod_blocks_three_questions() {
    /// A level whose bone meal answers are the test's.
    struct ModLevel<'a> {
        inner: &'a mut Level,
        valid: Option<bool>,
        success: bool,
        /// `isBonemealSuccess` was asked, and what it saw.
        rolls: Vec<(BlockPos, BlockStateId)>,
        /// `performBonemeal` ran, and what it saw.
        performed: Vec<(BlockPos, BlockStateId)>,
        /// How often `isValidBonemealTarget` was asked.
        asks: std::cell::Cell<u32>,
    }
    impl crate::level::BlockEntityNeighbors for ModLevel<'_> {}
    impl LevelAccess for ModLevel<'_> {
        fn day_time(&self) -> i64 {
            self.inner.day_time()
        }
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.inner.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.inner.set_raw(pos, state)
        }
        fn is_loaded(&self, pos: BlockPos) -> bool {
            self.inner.is_loaded(pos)
        }
        fn random(&mut self) -> &mut LegacyRandom {
            self.inner.random()
        }
        fn game_time(&self) -> i64 {
            self.inner.game_time()
        }
        fn emit(&mut self, event: LevelEvent) {
            self.inner.emit(event);
        }
        fn is_valid_bonemeal_target(&self, _pos: BlockPos, _state: BlockStateId) -> Option<bool> {
            self.asks.set(self.asks.get() + 1);
            self.valid
        }
        fn is_bonemeal_success(&mut self, pos: BlockPos, state: BlockStateId) -> bool {
            self.rolls.push((pos, state));
            self.success
        }
        fn perform_bonemeal(&mut self, _ticks: &mut Ticks, pos: BlockPos, state: BlockStateId) {
            self.performed.push((pos, state));
        }
    }
    let Some(f) = fixture() else { return };
    let b = &f.behaviours;
    let mut w = World::new(f, 1);
    w.floor("stone", 4);
    let pos = BlockPos::new(0, 64, 0);
    let stone = w.id("stone", &[]);
    let crop = w.id("wheat", &[("age", "0")]);
    // A block nothing in Horizon bonemeals: the level's answers take the meal,
    // the roll grows it, and the caller fires the growth particles and sound.
    w.put(pos, stone);
    let mut level = ModLevel {
        inner: &mut w.level,
        valid: Some(true),
        success: true,
        rolls: Vec::new(),
        performed: Vec::new(),
        asks: Default::default(),
    };
    assert!(b.use_bone_meal(&mut level, &mut w.ticks, pos, Direction::Up, None, None));
    assert_eq!(level.rolls, vec![(pos, stone)]);
    assert_eq!(level.performed, vec![(pos, stone)]);
    assert!(level.inner.events.iter().any(|e| matches!(
        e,
        LevelEvent::LevelEvent { id: 1505, pos: at, data: 15, .. } if *at == pos
    )));
    // A roll that fails still uses the meal up, without growing it.
    let mut level = ModLevel {
        inner: &mut w.level,
        valid: Some(true),
        success: false,
        rolls: Vec::new(),
        performed: Vec::new(),
        asks: Default::default(),
    };
    assert!(b.use_bone_meal(&mut level, &mut w.ticks, pos, Direction::Up, None, None));
    assert!(level.performed.is_empty());
    // Refused: not a target, no roll, no growth, no meal used.
    let mut level = ModLevel {
        inner: &mut w.level,
        valid: Some(false),
        success: true,
        rolls: Vec::new(),
        performed: Vec::new(),
        asks: Default::default(),
    };
    assert!(!b.use_bone_meal(&mut level, &mut w.ticks, pos, Direction::Up, None, None));
    assert!(level.rolls.is_empty() && level.performed.is_empty());
    // A block whose template bonemeals (a crop) is the mod's instead: the
    // block's own growth doesn't run.
    w.put(pos, crop);
    let mut level = ModLevel {
        inner: &mut w.level,
        valid: Some(true),
        success: true,
        rolls: Vec::new(),
        performed: Vec::new(),
        asks: Default::default(),
    };
    assert!(b.grow_crop(&mut level, &mut w.ticks, pos, None));
    assert_eq!(level.performed, vec![(pos, crop)]);
    assert_eq!(level.inner.block_state(pos), crop);
    // Refused by the mod: vanilla's growCrop stops, the crop keeps its meal
    // and doesn't grow.
    let mut level = ModLevel {
        inner: &mut w.level,
        valid: Some(false),
        success: true,
        rolls: Vec::new(),
        performed: Vec::new(),
        asks: Default::default(),
    };
    assert!(!b.grow_crop(&mut level, &mut w.ticks, pos, None));
    assert_eq!(level.inner.block_state(pos), crop);
    // Answered nothing, the crop keeps its own bone meal and grows.
    let mut level = ModLevel {
        inner: &mut w.level,
        valid: None,
        success: true,
        rolls: Vec::new(),
        performed: Vec::new(),
        asks: Default::default(),
    };
    assert!(b.grow_crop(&mut level, &mut w.ticks, pos, None));
    assert!(level.rolls.is_empty() && level.performed.is_empty());
    assert_ne!(level.inner.block_state(pos), crop, "the crop grew");
    // A client predicts the use with the same answer, where the block itself
    // takes no bone meal on a client.
    w.put(pos, stone);
    let mut level = ModLevel {
        inner: &mut w.level,
        valid: Some(true),
        success: true,
        rolls: Vec::new(),
        performed: Vec::new(),
        asks: Default::default(),
    };
    assert!(b.bone_meal_succeeds_on_client(&mut level, pos, Direction::Up, None, None));
    level.valid = Some(false);
    assert!(!b.bone_meal_succeeds_on_client(&mut level, pos, Direction::Up, None, None));
    // A target the event already asked about is not asked again: `growCrop`
    // takes the check, a refusal included.
    w.put(pos, crop);
    let mut level = ModLevel {
        inner: &mut w.level,
        valid: Some(true),
        success: true,
        rolls: Vec::new(),
        performed: Vec::new(),
        asks: Default::default(),
    };
    let check = b.is_valid_bonemeal_target(&mut level, pos, false);
    assert!(check.is_valid());
    assert!(b.grow_crop(&mut level, &mut w.ticks, pos, Some(check)));
    assert_eq!(level.asks.get(), 1);
    assert_eq!(level.performed, vec![(pos, crop)]);
    level.valid = Some(false);
    let refused = b.is_valid_bonemeal_target(&mut level, pos, false);
    assert!(!b.grow_crop(&mut level, &mut w.ticks, pos, Some(refused)));
    assert_eq!(level.asks.get(), 2);
}

#[test]
fn azalea_and_mangrove_grow() {
    let Some(f) = fixture() else { return };
    for (block, soil, log) in [
        ("azalea", "grass_block", "oak_log"),
        ("mangrove_propagule", "mud", "mangrove_log"),
    ] {
        let mut grew = false;
        for seed in 0..6 {
            let mut w = World::new(f, seed);
            w.floor(soil, 12);
            let state = w.id(block, &[]);
            w.put(BlockPos::new(0, 64, 0), state);
            for _ in 0..64 {
                if w.count(log) > 0 {
                    break;
                }
                w.bone_meal(BlockPos::new(0, 64, 0));
            }
            grew |= w.count(log) > 0;
        }
        assert!(grew, "{block} grows into a tree");
    }
}
#[test]
fn random_ticks_advance_sapling_stage_then_grow() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 3);
    w.floor("grass_block", 8);
    let sapling = w.id("oak_sapling", &[]);
    let pos = BlockPos::new(0, 64, 0);
    w.put(pos, sapling);
    for _ in 0..2000 {
        let state = w.level.block_state(pos);
        if !f.behaviours.is_randomly_ticking(state) {
            break;
        }
        f.behaviours.random_tick(&mut w.level, &mut w.ticks, pos);
    }
    assert_eq!(w.name(pos), "minecraft:oak_log");
}
#[test]
fn grass_bone_meal_places_grass_and_flowers() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 7);
    w.floor("grass_block", 8);
    assert!(w.bone_meal(BlockPos::new(0, 63, 0)));
    let plants = w.count("short_grass") + w.count("tall_grass");
    let flowers = w.count("dandelion")
        + w.count("poppy")
        + w.count("cornflower")
        + w.count("oxeye_daisy")
        + w.count("azure_bluet")
        + w.count("_tulip");
    assert!(plants > 10, "grass placed: {plants}");
    assert!(plants + flowers > 15);
    assert!(
        w.level
            .events
            .iter()
            .any(|e| matches!(e, LevelEvent::LevelEvent { id: 1505, .. }))
    );
}
#[test]
fn a_mod_can_place_the_biome_flower_of_grass_bone_meal() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 11);
    w.floor("grass_block", 8);
    let mut placed = 0;
    for _ in 0..20 {
        if f.behaviours.place_grass_bone_meal_flower(
            &mut w.level,
            &mut w.ticks,
            BlockPos::new(0, 64, 0),
        ) {
            placed += 1;
        }
    }
    assert!(placed > 0, "the biome has bone meal features");
    let flowers = w.count("dandelion")
        + w.count("poppy")
        + w.count("cornflower")
        + w.count("oxeye_daisy")
        + w.count("azure_bluet")
        + w.count("_tulip");
    assert!(flowers > 0, "flowers placed: {flowers}");
    // not on a solid block
    let stone = w.id("stone", &[]);
    w.put(BlockPos::new(2, 64, 2), stone);
    assert!(!f.behaviours.place_grass_bone_meal_flower(
        &mut w.level,
        &mut w.ticks,
        BlockPos::new(2, 64, 2)
    ));
}
#[test]
fn huge_mushroom_and_fungus_grow() {
    let Some(f) = fixture() else { return };
    let mut grew = (false, false);
    for seed in 0..8 {
        let mut w = World::new(f, seed);
        w.floor("mycelium", 8);
        let mushroom = w.id("red_mushroom", &[]);
        w.put(BlockPos::new(0, 64, 0), mushroom);
        for _ in 0..16 {
            w.bone_meal(BlockPos::new(0, 64, 0));
        }
        grew.0 |= w.count("red_mushroom_block") > 0 && w.count("mushroom_stem") > 0;
        let mut w = World::new(f, seed);
        w.floor("crimson_nylium", 8);
        let fungus = w.id("crimson_fungus", &[]);
        w.put(BlockPos::new(0, 64, 0), fungus);
        for _ in 0..16 {
            if w.count("crimson_stem") > 0 {
                break;
            }
            w.bone_meal(BlockPos::new(0, 64, 0));
        }
        grew.1 |= w.count("crimson_stem") > 0 && w.count("nether_wart_block") > 0;
    }
    assert!(grew.0, "huge red mushroom");
    assert!(grew.1, "huge crimson fungus");
}
#[test]
fn crops_age_with_bone_meal() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 11);
    let farmland = w.id("farmland", &[]);
    let pos = BlockPos::new(0, 64, 0);
    w.put(BlockPos::new(0, 63, 0), farmland);
    w.put(pos, w.id("wheat", &[]));
    let mut uses = 0;
    while w.bone_meal(pos) {
        uses += 1;
    }
    assert!((2..=4).contains(&uses), "wheat matured after {uses} uses");
    assert_eq!(w.level.block_state(pos), w.id("wheat", &[("age", "7")]));
    w.put(pos, w.id("torchflower_crop", &[]));
    assert!(w.bone_meal(pos));
    assert!(w.bone_meal(pos));
    assert_eq!(w.name(pos), "minecraft:torchflower");
    assert!(!w.bone_meal(pos), "torchflowers are not bonemealable");
}
/// A canceled `BonemealEvent` settles `growCrop`'s answer: a success takes
/// the use without growing anything, a failure leaves only `growWaterPlant`.
/// The event's `isValidBonemealTarget` is the check `growCrop` runs.
#[test]
fn a_settled_grow_crop_answer_skips_the_growth() {
    let Some(f) = fixture() else { return };
    let b = &f.behaviours;
    let mut w = World::new(f, 1);
    w.floor("stone", 4);
    let crop = BlockPos::new(0, 64, 0);
    let wheat = w.id("wheat", &[("age", "0")]);
    w.put(crop, wheat);
    let stone = BlockPos::new(3, 63, 0);
    w.put(BlockPos::new(3, 64, 0), w.id("water", &[("level", "0")]));
    assert!(
        b.is_valid_bonemeal_target(&mut w.level, crop, false)
            .is_valid()
    );
    assert!(
        b.is_valid_bonemeal_target(&mut w.level, crop, true)
            .is_valid()
    );
    assert!(
        !b.is_valid_bonemeal_target(&mut w.level, stone, false)
            .is_valid()
    );
    let before = w.level.blocks.clone();
    assert!(b.use_bone_meal(
        &mut w.level,
        &mut w.ticks,
        crop,
        Direction::Up,
        Some(true),
        None
    ));
    assert_eq!(w.level.blocks, before, "a successful cancel grows nothing");
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::LevelEvent { id: 1505, pos: at, data: 15, .. } if *at == crop
    )));
    assert!(!b.use_bone_meal(
        &mut w.level,
        &mut w.ticks,
        crop,
        Direction::Up,
        Some(false),
        None
    ));
    assert_eq!(w.level.block_state(crop), wheat);
    assert!(b.bone_meal_succeeds_on_client(&mut w.level, stone, Direction::Up, Some(true), None));
    assert!(!b.bone_meal_succeeds_on_client(&mut w.level, crop, Direction::Up, Some(false), None));
    // The water beside the clicked face still takes the meal.
    assert!(b.bone_meal_succeeds_on_client(&mut w.level, stone, Direction::Up, Some(false), None));
    assert!(b.use_bone_meal(
        &mut w.level,
        &mut w.ticks,
        stone,
        Direction::Up,
        Some(false),
        None,
    ));
    assert!(w.name(BlockPos::new(3, 64, 0)).ends_with("seagrass"));
}
#[test]
fn tall_flowers_and_seagrass() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 5);
    w.floor("dirt", 2);
    let fern = w.id("fern", &[]);
    w.put(BlockPos::new(0, 64, 0), fern);
    assert!(w.bone_meal(BlockPos::new(0, 64, 0)));
    assert_eq!(w.name(BlockPos::new(0, 64, 0)), "minecraft:large_fern");
    assert_eq!(w.name(BlockPos::new(0, 65, 0)), "minecraft:large_fern");
    let lilac = w.id("lilac", &[("half", "lower")]);
    w.put(BlockPos::new(1, 64, 0), lilac);
    assert!(w.bone_meal(BlockPos::new(1, 64, 0)));
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::BlockEvent {
            kind: "pop_block_item",
            ..
        }
    )));
}

#[test]
fn snowy_biomes_freeze_and_snow() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 1);
    w.level.biome = "minecraft:snowy_plains";
    w.floor("grass_block", 2);
    let water = w.id("water", &[]);
    w.put(BlockPos::new(1, 63, 0), water);
    let b = &f.behaviours;
    let grass = b
        .precipitation_info(&w.level, BlockPos::new(0, 70, 0))
        .unwrap();
    assert_eq!(grass.top, BlockPos::new(0, 64, 0));
    assert!(grass.snows_at_top && !grass.freezes_below);
    assert_eq!(grass.kind, PrecipitationKind::Snow);
    let pond = b
        .precipitation_info(&w.level, BlockPos::new(1, 70, 0))
        .unwrap();
    assert!(pond.freezes_below, "a water source at the edge freezes");
    w.level.biome = "minecraft:plains";
    let rain = b
        .precipitation_info(&w.level, BlockPos::new(0, 70, 0))
        .unwrap();
    assert!(!rain.snows_at_top && !rain.freezes_below);
    assert_eq!(rain.kind, PrecipitationKind::Rain);
}

/// `getHeightmapPos(MOTION_BLOCKING, pos)` goes through `Level.getHeight`:
/// inside -30000000 <= x, z < 30000000 the column is scanned; outside it
/// the top is the sea level + 1, whatever the column holds.
#[test]
fn motion_blocking_top_outside_the_world_edge_is_sea_level_plus_one() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 1);
    let stone = w.id("stone", &[]);
    let inside = [(-30_000_000, -30_000_000), (29_999_999, 29_999_999)];
    let outside = [
        (30_000_000, 0),
        (0, 30_000_000),
        (-30_000_001, 0),
        (0, -30_000_001),
    ];
    for &(x, z) in inside.iter().chain(&outside) {
        w.put(BlockPos::new(x, 100, z), stone);
    }
    let b = &f.behaviours;
    for &(x, z) in &inside {
        assert_eq!(
            b.motion_blocking_top(&w.level, BlockPos::new(x, 0, z)),
            BlockPos::new(x, 101, z),
            "inside ({x}, {z}) scans the column"
        );
    }
    let sea_plus_one = w.level.sea_level() + 1;
    for &(x, z) in &outside {
        assert_eq!(
            b.motion_blocking_top(&w.level, BlockPos::new(x, 0, z)),
            BlockPos::new(x, sea_plus_one, z),
            "outside ({x}, {z}) is the sea level + 1"
        );
    }
    // An empty outside column also answers sea level + 1, not the minimum Y.
    assert_eq!(
        b.motion_blocking_top(&w.level, BlockPos::new(30_000_000, 0, 5)),
        BlockPos::new(30_000_000, sea_plus_one, 5)
    );
}

/// `/place feature` on a live level reaches the hooks `ServerLevel` gives a
/// feature: a bonus chest's loot table, an End spike's crystals, an End
/// gateway's exit and a snowy biome's freezing (#20861).
#[test]
fn place_feature_fills_the_bonus_chest() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 5);
    w.floor("grass_block", 16);
    let (placed, _) = f
        .behaviours
        .place_feature(
            &mut w.level,
            &mut w.ticks,
            "minecraft:bonus_chest",
            BlockPos::new(0, 64, 0),
        )
        .expect("bonus_chest is a feature");
    assert!(placed);
    let chests: Vec<_> = w
        .level
        .block_entities
        .iter()
        .filter(|(at, _)| w.name(*at) == "minecraft:chest")
        .collect();
    let [(_, nbt)] = &chests[..] else {
        panic!("one chest: {:?}", w.level.block_entities);
    };
    use horizon_core::nbt::Tag;
    assert_eq!(
        nbt.get(&"LootTable".into()),
        Some(&Tag::String("minecraft:chests/spawn_bonus_chest".into()))
    );
    assert!(matches!(
        nbt.get(&"LootTableSeed".into()),
        Some(Tag::Long(_))
    ));
}
/// `EndSpikeFeature.place` builds the spike whose centre is in the origin's
/// chunk, and `placeSpike` adds its crystal.
#[test]
fn place_feature_puts_a_crystal_on_the_end_spike() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 5);
    // The level's seed is 0; its spikes sit on a circle of radius 42.
    let spike = crate::worldgen::end_spike::spikes_for_seed(0)[0];
    let (placed, entities) = f
        .behaviours
        .place_feature(
            &mut w.level,
            &mut w.ticks,
            "minecraft:end_spike",
            BlockPos::new(spike.center_x, 64, spike.center_z),
        )
        .expect("end_spike is a feature");
    assert!(placed);
    assert_eq!(entities.len(), 1, "the spike's crystal");
    use horizon_core::nbt::Tag;
    for crystal in &entities {
        assert_eq!(
            crystal.get(&"id".into()),
            Some(&Tag::String("minecraft:end_crystal".into()))
        );
        let Some(Tag::List(p)) = crystal.get(&"Pos".into()) else {
            panic!("Pos: {crystal:?}");
        };
        let [Tag::Double(x), Tag::Double(y), Tag::Double(z)] = p[..] else {
            panic!("Pos: {p:?}");
        };
        let [x, y, z] = [x, y, z].map(f64::from_bits);
        let at = BlockPos::new(x.floor() as i32, y as i32, z.floor() as i32);
        assert_eq!(w.name(at), "minecraft:fire", "the crystal stands in fire");
        assert_eq!(w.name(at.offset(0, -1, 0)), "minecraft:bedrock");
    }
}
#[test]
fn place_feature_end_gateway_return_leads_to_its_exit() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 5);
    let origin = BlockPos::new(0, 80, 0);
    let (placed, _) = f
        .behaviours
        .place_feature(
            &mut w.level,
            &mut w.ticks,
            "minecraft:end_gateway_return",
            origin,
        )
        .expect("end_gateway_return is a feature");
    assert!(placed, "vanilla reports success");
    assert_eq!(w.name(origin), "minecraft:end_gateway");
    let Some((_, nbt)) = w
        .level
        .block_entities
        .iter()
        .rev()
        .find(|(at, _)| *at == origin)
    else {
        panic!("a gateway block entity: {:?}", w.level.block_entities);
    };
    use horizon_core::nbt::Tag;
    assert_eq!(
        nbt.get(&"exit_portal".into()),
        Some(&Tag::IntArray(vec![100, 50, 0]))
    );
    assert_eq!(nbt.get(&"ExactTeleport".into()), Some(&Tag::Byte(1)));
}
#[test]
fn place_feature_freeze_top_layer_freezes_and_snows() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 5);
    w.level.biome = "minecraft:snowy_plains";
    w.floor("grass_block", 16);
    let water = w.id("water", &[]);
    w.put(BlockPos::new(1, 63, 0), water);
    let (placed, _) = f
        .behaviours
        .place_feature(
            &mut w.level,
            &mut w.ticks,
            "minecraft:freeze_top_layer",
            BlockPos::new(0, 64, 0),
        )
        .expect("freeze_top_layer is a feature");
    assert!(placed);
    assert_eq!(w.name(BlockPos::new(1, 63, 0)), "minecraft:ice");
    assert_eq!(w.name(BlockPos::new(0, 64, 0)), "minecraft:snow");
    assert_eq!(
        w.level.block_state(BlockPos::new(0, 63, 0)),
        w.id("grass_block", &[("snowy", "true")])
    );
}

#[test]
fn a_template_with_entities_and_no_blocks_places_them() {
    use {
        crate::worldgen::structure::{EntityInfo, Mirror, Rotation, StructureTemplate, save_nbt},
        horizon_core::nbt::{Compound, JavaString, Tag},
    };
    let Some(f) = fixture() else { return };
    let resources = f
        .behaviours
        .live_features()
        .and_then(|features| features.structure_resources())
        .expect("structure resources");
    let mut pig = Compound::new();
    pig.insert("id".into(), Tag::String("minecraft:pig".into()));
    let pig = EntityInfo {
        pos: [0.5, 0.0, 0.5],
        block_pos: [0, 0, 0],
        nbt: pig,
    };
    // StructureTemplate.placeInWorld places when there are blocks, or entities
    // it does not ignore.
    for (entities, ignore_entities, expected) in [
        (vec![pig.clone()], false, true),
        (vec![pig], true, false),
        (vec![], false, false),
    ] {
        let mut w = World::new(f, 0);
        let tag = save_nbt(
            f.registry,
            &resources.transforms,
            [1, 1, 1],
            Vec::new(),
            &entities,
            horizon_core::version::DATA_VERSION,
        );
        let template = StructureTemplate::from_nbt(&tag, f.registry, &resources.transforms);
        let settings = TemplateSettings {
            mirror: Mirror::None,
            rotation: Rotation::None,
            ignore_entities,
            known_shape: false,
            integrity: 1.0,
            seed: 0,
            flags: flags::UPDATE_CLIENTS,
        };
        let (placed, spawned) = f
            .behaviours
            .place_template(
                &mut w.level,
                &mut w.ticks,
                &template,
                BlockPos::new(3, 64, -2),
                settings,
            )
            .expect("structure resources");
        let what = format!("{} entities, ignored {ignore_entities}", entities.len());
        assert_eq!(placed, expected, "{what}");
        assert_eq!(spawned.len(), usize::from(expected), "{what}");
        if let Some(nbt) = spawned.first() {
            assert_eq!(
                nbt.get(&JavaString::from("id")),
                Some(&Tag::String("minecraft:pig".into()))
            );
            let pos = [3.5, 64.0, -1.5].map(|v: f64| Tag::Double(v.to_bits()));
            assert_eq!(
                nbt.get(&JavaString::from("Pos")),
                Some(&Tag::List(pos.to_vec()))
            );
        }
    }
}
#[test]
fn eyeblossoms_open_at_night_and_wake_neighbours() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 2);
    w.floor("grass_block", 4);
    let closed = w.id("closed_eyeblossom", &[]);
    w.put(BlockPos::new(0, 64, 0), closed);
    w.put(BlockPos::new(2, 64, 1), closed);
    f.behaviours
        .random_tick(&mut w.level, &mut w.ticks, BlockPos::new(0, 64, 0));
    assert_eq!(
        w.name(BlockPos::new(0, 64, 0)),
        "minecraft:closed_eyeblossom",
        "closed by day"
    );
    w.level.day = 13000;
    f.behaviours
        .random_tick(&mut w.level, &mut w.ticks, BlockPos::new(0, 64, 0));
    assert_eq!(w.name(BlockPos::new(0, 64, 0)), "minecraft:open_eyeblossom");
    let block = f.behaviours.block(closed);
    assert!(
        w.ticks.has_block_tick(BlockPos::new(2, 64, 1), block),
        "neighbour scheduled"
    );
    assert!(w.level.events.iter().any(|e| matches!(e, LevelEvent::Sound { sound, .. } if &**sound == "minecraft:block.eyeblossom.open_long")));
}
/// A data pack's `gameplay/eyeblossom_open` timeline layer replaces the
/// built-in day window: vanilla samples the attribute
/// (`level.environmentAttributes().getValue(EYEBLOSSOM_OPEN, pos)`), so a pack
/// whose track opens only from tick 1000 to 2000 blooms then — not at night.
#[test]
fn a_datapack_eyeblossom_timeline_shifts_the_bloom_window() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 4);
    w.floor("grass_block", 4);
    let pos = BlockPos::new(0, 64, 0);
    w.put(pos, w.id("closed_eyeblossom", &[]));
    let pack = serde_json::json!({
        "clock": "minecraft:overworld",
        "period_ticks": 24000,
        "tracks": {
            "minecraft:gameplay/eyeblossom_open": {
                "keyframes": [
                    {"ticks": 1000, "value": true},
                    {"ticks": 2000, "value": false},
                ],
            },
        },
    });
    let timeline = crate::environment_timeline::Timeline::parse(&pack).expect("timeline");
    let mut builder = crate::environment_system::Builder::default();
    builder.timeline_layer(&timeline);
    w.level.eyeblossom_system = Some(builder.build());
    // Tick 13000 is inside the built-in window but outside the pack's: stays closed.
    w.level.day = 13_000;
    f.behaviours.random_tick(&mut w.level, &mut w.ticks, pos);
    assert_eq!(
        w.name(pos),
        "minecraft:closed_eyeblossom",
        "the pack's window has not opened at 13000"
    );
    // Tick 1500 is inside the pack's window but outside the built-in one: opens.
    w.level.day = 1500;
    f.behaviours.random_tick(&mut w.level, &mut w.ticks, pos);
    assert_eq!(
        w.name(pos),
        "minecraft:open_eyeblossom",
        "the pack's window opens at 1500"
    );
}
/// `EyeblossomBlock.Type.spawnTransformParticle` (and the same call in
/// `FlowerPotBlock.randomTick`): a state change draws a lifetime and a
/// velocity from the level random and sends one trail particle from the
/// block's centre, coloured by the type the block becomes.
#[test]
fn eyeblossom_state_changes_send_one_trail_particle_of_the_new_colour() {
    let Some(f) = fixture() else { return };
    // `EyeblossomBlock.Type.OPEN` and `CLOSED`'s `particleColor`.
    let (open_color, closed_color) = (16_545_810_u32, 6_250_335_u32);
    // The target and duration `EyeblossomBlock.Type.spawnTransformParticle`
    // sends for these level seeds: taken from the pinned 26.3 jar, its own
    // `RandomSource.create(seed)` and `Vec3` at the block's centre, not from
    // the formulas under test.
    let (open_target, open_duration) = (
        [
            0.806_652_791_887_043_2,
            66.159_363_459_920_83,
            0.988_928_599_005_058_9,
        ],
        24,
    );
    let (closed_target, closed_duration) = (
        [
            1.827_759_314_454_496,
            66.677_501_862_415_44,
            1.611_892_263_437_135_8,
        ],
        24,
    );
    fn trails(w: &World) -> Vec<(BlockPos, [f64; 3], u32, i32)> {
        w.level
            .events
            .iter()
            .filter_map(|e| match e {
                LevelEvent::TrailParticle {
                    pos,
                    target,
                    color,
                    duration,
                } => Some((*pos, *target, *color, *duration)),
                _ => None,
            })
            .collect()
    }
    // A planted closed flower at night opens: the OPEN type's colour.
    let mut w = World::new(f, 7);
    w.floor("grass_block", 4);
    let pos = BlockPos::new(0, 64, 0);
    w.put(pos, w.id("closed_eyeblossom", &[]));
    w.level.day = 13000;
    f.behaviours.random_tick(&mut w.level, &mut w.ticks, pos);
    assert_eq!(w.name(pos), "minecraft:open_eyeblossom");
    assert_eq!(
        trails(&w),
        vec![(pos, open_target, open_color, open_duration)],
        "the opening flower sends the open type's trail"
    );
    // A potted open flower by day closes: the CLOSED type's colour.
    let mut w = World::new(f, 9);
    w.floor("grass_block", 4);
    let pot = BlockPos::new(1, 64, 1);
    w.put(pot, w.id("potted_open_eyeblossom", &[]));
    w.level.day = 6000;
    f.behaviours.random_tick(&mut w.level, &mut w.ticks, pot);
    assert_eq!(w.name(pot), "minecraft:potted_closed_eyeblossom");
    assert_eq!(
        trails(&w),
        vec![(pot, closed_target, closed_color, closed_duration)],
        "the closing pot sends the closed type's trail"
    );
}
#[test]
fn turtle_eggs_crack_at_dawn_on_sand() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 3);
    w.floor("sand", 1);
    let egg = w.id("turtle_egg", &[]);
    let pos = BlockPos::new(0, 64, 0);
    w.put(pos, egg);
    w.level.day = 21500;
    f.behaviours.random_tick(&mut w.level, &mut w.ticks, pos);
    assert_eq!(
        w.level.block_state(pos),
        w.id("turtle_egg", &[("hatch", "1")])
    );
    f.behaviours.random_tick(&mut w.level, &mut w.ticks, pos);
    f.behaviours.random_tick(&mut w.level, &mut w.ticks, pos);
    assert_eq!(w.name(pos), "minecraft:air", "hatched");
}
#[test]
fn sniffer_eggs_crack_twice_then_hatch_a_snifflet() {
    let Some(f) = fixture() else { return };
    let mut w = World::new(f, 5);
    w.floor("moss_block", 1);
    let egg = w.id("sniffer_egg", &[]);
    let pos = BlockPos::new(0, 64, 0);
    f.behaviours
        .set_block(&mut w.level, &mut w.ticks, pos, egg, flags::UPDATE_ALL);
    let block = f.behaviours.block(egg);
    assert!(
        w.ticks.has_block_tick(pos, block),
        "placing schedules the first stage"
    );
    for stage in 1..=2 {
        f.behaviours
            .scheduled_block_tick(&mut w.level, &mut w.ticks, pos);
        assert_eq!(
            w.level.block_state(pos),
            w.id("sniffer_egg", &[("hatch", &stage.to_string())])
        );
    }
    f.behaviours
        .scheduled_block_tick(&mut w.level, &mut w.ticks, pos);
    assert_eq!(w.name(pos), "minecraft:air", "hatched");
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::BlockEvent {
            kind: "hatch_sniffer",
            ..
        }
    )));
}
/// `SnifferEggBlock.hatchBoost`: the ground under a placed egg is tested
/// against the world's `#sniffer_egg_hatch_boost`, so a data pack that replaces
/// it with pale moss makes pale moss boost (level event 3009) and moss not.
#[test]
#[ignore = "daily"]
fn a_data_pack_s_hatch_boost_tag_picks_the_ground_that_hatches_sooner() {
    use crate::worldgen::overrides::WorldgenOverrides;
    let Some(base) = fixture() else { return };
    let root = std::env::var_os("HORIZON_RESOURCES")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../.local/horizon-client")
                .join(horizon_core::VANILLA_VERSION)
        });
    let mut overrides = WorldgenOverrides::default();
    overrides.add_tag(
        "block_tags",
        "minecraft:sniffer_egg_hatch_boost",
        "file/pale",
        r#"{"replace":true,"values":["minecraft:pale_moss_block"]}"#.into(),
    );
    let data = GeneratorData::load_with(&root.join("worldgen"), base.registry, &overrides)
        .expect("worldgen data");
    let behaviours = Behaviours::load(base.registry, &root).expect("behaviours");
    let features = LiveFeatures::new(&data).expect("features").expect("bundle");
    behaviours.set_live_features(Arc::new(features));
    let f: &'static Fixture = Box::leak(Box::new(Fixture {
        registry: base.registry,
        behaviours,
    }));
    for (ground, boosted) in [("pale_moss_block", true), ("moss_block", false)] {
        let mut w = World::new(f, 5);
        w.floor(ground, 1);
        let pos = BlockPos::new(0, 64, 0);
        let egg = w.id("sniffer_egg", &[]);
        f.behaviours
            .set_block(&mut w.level, &mut w.ticks, pos, egg, flags::UPDATE_ALL);
        let particles =
            w.level.events.iter().any(
                |e| matches!(e, LevelEvent::LevelEvent { id: 3009, pos: at, .. } if *at == pos),
            );
        assert_eq!(particles, boosted, "{ground}");
    }
}
#[test]
fn a_non_strict_template_updates_its_shapes_and_neighbours() {
    use crate::worldgen::structure::{BlockInfo, Mirror, Rotation, StructureTemplate, save_nbt};
    let Some(f) = fixture() else { return };
    let resources = f
        .behaviours
        .live_features()
        .and_then(|features| features.structure_resources())
        .expect("structure resources");
    for strict in [false, true] {
        let mut w = World::new(f, 0);
        let fence = w.id("oak_fence", &[]);
        let power = w.id("redstone_block", &[]);
        let block = |pos: [i32; 3], state: BlockStateId| BlockInfo {
            pos,
            state,
            nbt: None,
        };
        let blocks = vec![
            block([0, 0, 0], fence),
            block([1, 0, 0], fence),
            block([2, 0, 0], power),
        ];
        let tag = save_nbt(
            f.registry,
            &resources.transforms,
            [3, 1, 1],
            blocks,
            &[],
            horizon_core::version::DATA_VERSION,
        );
        let template = StructureTemplate::from_nbt(&tag, f.registry, &resources.transforms);
        let lamp = w.id("redstone_lamp", &[("lit", "false")]);
        w.put(BlockPos::new(3, 64, 0), lamp);
        let settings = TemplateSettings {
            mirror: Mirror::None,
            rotation: Rotation::None,
            ignore_entities: true,
            known_shape: strict,
            integrity: 1.0,
            seed: 0,
            // StructureBlockEntity.placeStructure's `2 | (strict ? 816 : 0)`.
            flags: flags::UPDATE_CLIENTS | if strict { 816 } else { 0 },
        };
        let (placed, _) = f
            .behaviours
            .place_template(
                &mut w.level,
                &mut w.ticks,
                &template,
                BlockPos::new(0, 64, 0),
                settings,
            )
            .expect("structure resources");
        assert!(placed);
        // The middle fence: placing the redstone block connects its east side,
        // only the shape pass connects its west side to the fence placed before
        // it.
        let connected = w.id("oak_fence", &[("east", "true"), ("west", "true")]);
        let lit = w.id("redstone_lamp", &[("lit", "true")]);
        assert_eq!(
            w.level.block_state(BlockPos::new(1, 64, 0)) == connected,
            !strict,
            "strict {strict}: the middle fence connects to the fence placed before it"
        );
        assert_eq!(
            w.level.block_state(BlockPos::new(3, 64, 0)) == lit,
            !strict,
            "strict {strict}: the lamp next to the template lights"
        );
    }
}

/// One random tick of `state` at the origin with the crop hook answering
/// `answer`: the block after it, what the hooks heard, and the random's state.
fn crop_tick(
    f: &'static Fixture,
    state: (&str, &[(&str, &str)]),
    soil: &str,
    answer: Option<bool>,
) -> (World, u64) {
    let mut w = World::new(f, 11);
    w.floor(soil, 2);
    let origin = BlockPos::new(0, 64, 0);
    let id = w.id(state.0, state.1);
    w.put(origin, id);
    w.level.crop = answer;
    f.behaviours.random_tick(&mut w.level, &mut w.ticks, origin);
    let rolled = w.level.random.state();
    (w, rolled)
}

#[test]
fn the_crop_hook_decides_growth_and_keeps_vanillas_rolls() {
    let Some(f) = fixture() else { return };
    let origin = BlockPos::new(0, 64, 0);
    let wheat = ("wheat", &[("age", "0")][..]);
    let (vanilla, rolled) = crop_tick(f, wheat, "farmland", None);
    let [(at, roll)] = vanilla.level.crop_asked[..] else {
        panic!("one Pre: {:?}", vanilla.level.crop_asked);
    };
    assert_eq!(at, origin);
    let young = vanilla.id("wheat", &[("age", "0")]);
    let grown = vanilla.id("wheat", &[("age", "1")]);
    assert_eq!(vanilla.level.block_state(origin) == grown, roll);
    for answer in [false, true] {
        let (w, after) = crop_tick(f, wheat, "farmland", Some(answer));
        assert_eq!(after, rolled, "the roll is drawn whatever the mod says");
        assert_eq!(w.level.block_state(origin) == grown, answer);
        let posts: &[_] = if answer { &[(origin, young)] } else { &[] };
        assert_eq!(w.level.crop_grown, posts);
    }

    // Cactus asks for the block above, and a denied one doesn't age.
    let cactus = ("cactus", &[("age", "0")][..]);
    let (w, _) = crop_tick(f, cactus, "sand", Some(false));
    assert_eq!(w.level.crop_asked, [(origin.offset(0, 1, 0), true)]);
    assert_eq!(w.level.block_state(origin), w.id("cactus", &[("age", "0")]));
}

#[test]
fn live_mod_feature_hooks_see_the_complete_placement_once_on_success_only() {
    use crate::worldgen::mod_features::{
        ModFeature, ModFeatureRandom, ModFeatureType, ModFeatureTypes, ModFeatureWorld,
        with_test_types,
    };

    #[derive(Clone, Copy)]
    struct Pair(BlockStateId, BlockStateId);
    impl ModFeatureType for Pair {
        fn decode(&self, _: &str) -> Result<Arc<dyn ModFeature>, String> {
            Ok(Arc::new(*self))
        }
    }
    impl ModFeature for Pair {
        fn place(
            &self,
            world: &mut dyn ModFeatureWorld,
            _: &mut dyn ModFeatureRandom,
            [x, y, z]: [i32; 3],
        ) -> Result<bool, String> {
            assert!(world.set_block([x, y, z], self.0, flags::UPDATE_ALL));
            if x == 3 {
                // A late storage failure must also undo repeated writes to the first cell.
                assert!(world.set_block([x, y, z], self.1, flags::UPDATE_ALL));
            }
            if x != 1 {
                let chest = [x + 1, y, z];
                assert!(world.set_block(chest, self.1, flags::UPDATE_ALL));
                assert!(world.block_entity(chest, Default::default()));
            }
            Ok(x != 0)
        }
    }
    let Some(f) = fixture() else { return };
    let stone = f.registry.default_state("minecraft:stone").unwrap();
    let chest = f.registry.default_state("minecraft:chest").unwrap();
    let mut types = ModFeatureTypes::new();
    types.insert("test_live:pair".to_owned(), Arc::new(Pair(stone, chest)));
    with_test_types(&types, || {
        for x in 0..=3 {
            let mut w = World::new(f, 5);
            let first = BlockPos::new(x, 64, 0);
            let second = BlockPos::new(x + 1, 64, 0);
            w.level.watch = Some(second);
            w.level.refuse_write = (x == 3).then_some(second);
            let (placed, _) = f
                .behaviours
                .place_inline_feature(
                    &mut w.level,
                    &mut w.ticks,
                    r#"{"type":"test_live:pair"}"#,
                    first,
                )
                .unwrap();
            assert_eq!(placed, matches!(x, 1 | 2));
            match x {
                0 | 3 => {
                    assert_eq!(w.level.block_state(first), w.level.air);
                    assert_eq!(w.level.block_state(second), w.level.air);
                    assert!(w.level.block_entities.is_empty());
                    assert!(w.level.on_place.is_empty());
                    assert!(w.level.neighbor_states.is_empty());
                }
                1 => {
                    assert_eq!(w.level.on_place, [(first, w.level.air, false)]);
                    assert_eq!(w.level.neighbor_states, [w.level.air]);
                }
                _ => {
                    assert_eq!(
                        w.level.on_place,
                        [(first, chest, true), (second, chest, true)]
                    );
                    assert_eq!(w.level.neighbor_states, [chest]);
                }
            }
        }
    });
}

/// Live `place_inline_feature` forwards the level's dimension id and world seed to mod features.
#[test]
fn place_inline_feature_reads_live_level_dimension_and_seed() {
    use crate::worldgen::mod_features::{
        ModFeature, ModFeatureRandom, ModFeatureType, ModFeatureTypes, ModFeatureWorld,
        with_test_types,
    };
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    let Some(f) = fixture() else { return };

    struct RecorderType(Arc<Mutex<Vec<(Option<String>, Option<i64>)>>>);
    struct Recorder(Arc<Mutex<Vec<(Option<String>, Option<i64>)>>>);
    impl ModFeatureType for RecorderType {
        fn decode(&self, _json: &str) -> Result<Arc<dyn ModFeature>, String> {
            Ok(Arc::new(Recorder(self.0.clone())))
        }
    }
    impl ModFeature for Recorder {
        fn place(
            &self,
            world: &mut dyn ModFeatureWorld,
            _: &mut dyn ModFeatureRandom,
            _: [i32; 3],
        ) -> Result<bool, String> {
            self.0
                .lock()
                .unwrap()
                .push((world.dimension().map(str::to_owned), world.seed()));
            Ok(true)
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let types: ModFeatureTypes = BTreeMap::from([(
        "test_live:record".to_owned(),
        Arc::new(RecorderType(seen.clone())) as Arc<dyn ModFeatureType>,
    )]);
    with_test_types(&types, || {
        for (dim, expected, seed) in [
            (Dimension::Overworld, "minecraft:overworld", 111),
            (Dimension::Nether, "minecraft:the_nether", 222),
        ] {
            let mut w = World::new(f, 5);
            w.level.dimension = dim;
            w.level.world_seed = seed;
            let (placed, _) = f
                .behaviours
                .place_inline_feature(
                    &mut w.level,
                    &mut w.ticks,
                    r#"{"type":"test_live:record"}"#,
                    BlockPos::new(0, 64, 0),
                )
                .expect("inline mod feature decodes");
            assert!(placed);
            assert_eq!(
                seen.lock().unwrap().pop(),
                Some((Some(expected.to_owned()), Some(seed)))
            );
        }
        assert!(seen.lock().unwrap().is_empty(), "no extra records");
    });
}
