//! A soil's `canSustainPlant` answer against the plant's own rule, over an in-memory level. Needs
//! the prepared client resources (skipped when absent), as `tests` does.
use super::tests::{TestLevel, fixture};
use super::*;

/// A planter answers only for a specific plant and soil state at its own position.
struct Soil {
    inner: TestLevel,
    soil: Option<(BlockStateId, BlockStateId, BlockPos, bool)>,
    /// A second plant the same planter always lets stand.
    also_supports: Option<(BlockStateId, BlockStateId, BlockPos)>,
    /// A plant and the one state its own `mayPlaceOn` allows.
    plant: Option<(BlockStateId, BlockStateId)>,
}
impl BlockEntityNeighbors for Soil {}

impl LevelAccess for Soil {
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
    fn sky_light(&self, pos: BlockPos) -> i32 {
        self.inner.sky_light(pos)
    }
    fn emit(&mut self, event: LevelEvent) {
        self.inner.emit(event);
    }
    fn before_can_sustain_plant(
        &self,
        state: BlockStateId,
        ground: BlockStateId,
        ground_pos: BlockPos,
        sustains: &mut Option<bool>,
    ) {
        if self.also_supports == Some((state, ground, ground_pos)) {
            *sustains = Some(true);
        } else if let Some((plant, soil, pos, answer)) = self.soil
            && (state, ground, ground_pos) == (plant, soil, pos)
        {
            *sustains = Some(answer);
        }
    }
    fn before_may_place_on(
        &self,
        state: BlockStateId,
        ground: BlockStateId,
        _ground_pos: BlockPos,
        may: &mut Option<bool>,
    ) {
        if let Some((plant, on)) = self.plant
            && state == plant
        {
            *may = Some(ground == on);
        }
    }
}
impl Soil {
    fn new(b: &Behaviours) -> Self {
        Self {
            inner: TestLevel::new(b),
            soil: None,
            also_supports: None,
            plant: None,
        }
    }
}

#[test]
#[ignore = "daily"]
fn a_soils_answer_comes_before_the_plants_may_place_on() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (dandelion, stone, grass, cobblestone) = (
        state("minecraft:dandelion"),
        state("minecraft:stone"),
        state("minecraft:grass_block"),
        state("minecraft:cobblestone"),
    );
    let mut level = Soil::new(b);
    let mut ticks = Ticks::new(0);
    ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    let place = |level: &mut Soil, ticks: &mut Ticks| {
        let ctx = PlaceContext {
            clicked_pos: ground,
            face: Direction::Up,
            hit: horizon_core::geometry::Vec3::new(1.5, 2.0, 1.5),
            inside: false,
            source: PlacementSource::Player {
                yaw: 0.0,
                pitch: 0.0,
                sneaking: false,
            },
            item: "minecraft:dandelion".into(),
            can_use_game_master_blocks: false,
        };
        b.place_block(level, ticks, &ctx)
    };

    // Default: no soil answers, so vanilla's rule runs. A dandelion stands on grass and not on stone.
    level.set_raw(ground, grass);
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.set_raw(ground, stone);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
    assert_eq!(
        place(&mut level, &mut ticks),
        PlaceOutcome::Failed,
        "no answer from the soil refuses the dandelion on stone"
    );

    // Allow: the soil lets the dandelion stand on stone, so it is placed there.
    level.soil = Some((dandelion, stone, ground, true));
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    assert!(matches!(
        place(&mut level, &mut ticks),
        PlaceOutcome::Placed { pos: p, .. } if p == pos
    ));
    assert_eq!(level.block_state(pos), dandelion);
    // A soil that answers for stone leaves other soil to vanilla.
    level.set_raw(pos, b.air());
    level.set_raw(ground, grass);
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.set_raw(ground, cobblestone);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));

    // Deny: the soil refuses a dandelion on grass, where vanilla allows it.
    level.soil = Some((dandelion, grass, ground, false));
    level.set_raw(ground, grass);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
    assert_eq!(place(&mut level, &mut ticks), PlaceOutcome::Failed);
    // A planted dandelion pops off when its ground turns to a soil that refuses it.
    level.soil = None;
    level.set_raw(pos, dandelion);
    level.soil = Some((dandelion, grass, ground, false));
    level.set_raw(ground, stone);
    b.set_block(&mut level, &mut ticks, ground, grass, flags::UPDATE_ALL);
    assert_eq!(level.block_state(pos), b.air());

    // The soil's answer comes before the plant's own: the plant allows only stone, the soil
    // refuses stone and allows grass, and the soil's answer wins both ways.
    level.set_raw(pos, b.air());
    level.plant = Some((dandelion, stone));
    level.soil = Some((dandelion, stone, ground, false));
    level.set_raw(ground, stone);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.soil = Some((dandelion, grass, ground, true));
    level.set_raw(ground, grass);
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    // With no answer from that soil the plant's `mayPlaceOn` decides.
    level.soil = Some((dandelion, cobblestone, ground, true));
    level.set_raw(ground, stone);
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.set_raw(ground, grass);
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
}

#[test]
#[ignore = "daily"]
fn special_plants_obey_the_soil_without_losing_their_other_guards() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let stone = state("minecraft:stone");
    let sand = state("minecraft:sand");
    let water = state("minecraft:water");
    let cactus = state("minecraft:cactus");
    let cane = state("minecraft:sugar_cane");
    let bamboo = state("minecraft:bamboo");
    let sapling = state("minecraft:bamboo_sapling");
    let mushroom = state("minecraft:brown_mushroom");
    let planter = state("minecraft:stone_slab");
    let mut level = Soil::new(b);
    let mut ticks = Ticks::new(0);
    ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
    let ground = BlockPos::new(4, 63, 4);
    let pos = ground.offset(0, 1, 0);
    let above = pos.offset(0, 1, 0);
    let beside = pos.offset(1, 0, 0);
    let adjacent = ground.offset(1, 0, 0);
    let survives = |level: &Soil, plant| b.signals(level, &ticks).can_survive(plant, pos);

    level.set_raw(ground, planter);
    for plant in [cactus, cane, bamboo, sapling, mushroom] {
        level.soil = None;
        assert!(!survives(&level, plant));
        level.soil = Some((plant, planter, ground, true));
        assert!(survives(&level, plant));
    }

    // Ordinary cane needs neighbouring water, but an irrigated planter supplies its own.
    level.set_raw(ground, sand);
    level.soil = None;
    assert!(!survives(&level, cane));
    level.set_raw(adjacent, water);
    assert!(survives(&level, cane));
    level.soil = Some((cane, sand, ground, false));
    assert!(!survives(&level, cane));
    level.set_raw(adjacent, b.air());
    for plant in [cactus, bamboo, sapling, mushroom] {
        level.soil = None;
        assert!(survives(&level, plant));
        level.soil = Some((plant, sand, ground, false));
        assert!(!survives(&level, plant));
    }

    for plant in [cactus, cane, bamboo] {
        level.set_raw(ground, plant);
        level.soil = Some((plant, plant, ground, false));
        assert!(survives(&level, plant));
    }
    level.set_raw(ground, stone);
    level.soil = Some((cactus, stone, ground, true));
    for obstruction in [stone, state("minecraft:lava")] {
        level.set_raw(beside, obstruction);
        assert!(!survives(&level, cactus));
    }
    level.set_raw(beside, b.air());
    level.set_raw(above, water);
    assert!(!survives(&level, cactus));
    level.set_raw(above, b.air());
    assert!(survives(&level, cactus));
}

fn bamboo_on(pos: BlockPos) -> PlaceContext {
    PlaceContext {
        clicked_pos: pos,
        face: Direction::Up,
        hit: horizon_core::geometry::Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 1.0,
            f64::from(pos.z) + 0.5,
        ),
        inside: false,
        source: PlacementSource::Player {
            yaw: 0.0,
            pitch: 0.0,
            sneaking: false,
        },
        item: "minecraft:bamboo".into(),
        can_use_game_master_blocks: false,
    }
}

#[test]
#[ignore = "daily"]
fn bamboo_placement_uses_the_candidate_state_and_rechecks_when_the_soil_changes() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let stone = state("minecraft:stone");
    let sand = state("minecraft:sand");
    let bamboo = state("minecraft:bamboo");
    let sapling = state("minecraft:bamboo_sapling");
    let mut level = Soil::new(b);
    let mut ticks = Ticks::new(0);
    ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
    let ground = BlockPos::new(4, 63, 4);
    let pos = ground.offset(0, 1, 0);
    let above = pos.offset(0, 1, 0);
    let ctx = bamboo_on(ground);
    let placement = |level: &mut Soil, ticks: &mut Ticks| {
        b.state_for_placement(level, ticks, b.block(bamboo), &ctx)
    };
    level.set_raw(ground, stone);
    level.soil = Some((sapling, stone, ground, true));
    level.set_raw(pos, state("minecraft:water"));
    assert_eq!(placement(&mut level, &mut ticks), None);
    level.set_raw(pos, b.air());
    assert_eq!(placement(&mut level, &mut ticks), Some(sapling));
    level.set_raw(above, bamboo);
    assert_eq!(placement(&mut level, &mut ticks), None);
    level.soil = Some((bamboo, stone, ground, true));
    assert_eq!(placement(&mut level, &mut ticks), Some(bamboo));
    level.set_raw(above, b.air());
    level.set_raw(ground, sand);
    level.soil = Some((sapling, sand, ground, false));
    assert_eq!(placement(&mut level, &mut ticks), None);
    level.set_raw(ground, stone);
    level.soil = Some((sapling, stone, ground, true));
    assert!(
        matches!(b.place_block(&mut level, &mut ticks, &ctx), PlaceOutcome::Placed { state, .. } if state == sapling)
    );
    level.soil = Some((sapling, sand, ground, false));
    b.set_block(&mut level, &mut ticks, ground, sand, flags::UPDATE_ALL);
    assert_eq!(level.block_state(pos), b.air());
}

#[test]
#[ignore = "daily"]
fn bamboo_growth_needs_support_for_the_replacement_stalk() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let sapling = state("minecraft:bamboo_sapling");
    let stalk = state("minecraft:bamboo");
    let sand = state("minecraft:sand");
    let stone = state("minecraft:stone");
    let ground = BlockPos::new(4, 63, 4);
    let pos = ground.offset(0, 1, 0);
    let above = pos.offset(0, 1, 0);
    let mut level = Soil::new(b);
    let mut ticks = Ticks::new(0);
    ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
    level.set_raw(ground, sand);
    level.also_supports = Some((sapling, sand, ground));
    level.soil = Some((stalk, sand, ground, false));
    assert!(matches!(
        b.place_block(&mut level, &mut ticks, &bamboo_on(ground)),
        PlaceOutcome::Placed { state, .. } if state == sapling
    ));

    // Neither growth nor placing another bamboo should leave a dangling upper block.
    *level.random() = LegacyRandom::new(0);
    b.random_tick(&mut level, &mut ticks, pos);
    assert_eq!(level.block_state(pos), sapling);
    assert_eq!(level.block_state(above), b.air());
    assert!(!b.use_bone_meal(&mut level, &mut ticks, pos, Direction::Up, None, None));
    assert_eq!(
        b.place_block(&mut level, &mut ticks, &bamboo_on(pos)),
        PlaceOutcome::Failed
    );
    assert_eq!(level.block_state(above), b.air());
    // An independent shape update can come from a command or another block.
    b.set_block(&mut level, &mut ticks, above, stalk, flags::UPDATE_ALL);
    assert_eq!(level.block_state(above), stalk);
    assert_eq!(level.block_state(pos), sapling);
    level.set_raw(above, b.air());

    // A grant for just the sapling on stone does not transfer to the stalk.
    level.set_raw(ground, stone);
    level.also_supports = Some((sapling, stone, ground));
    level.soil = None;
    assert!(!b.grow_crop(&mut level, &mut ticks, pos, None));
    level.soil = Some((stalk, stone, ground, true));
    assert!(
        b.placement_preview(&mut level, &mut ticks, &bamboo_on(pos))
            .is_some_and(|plan| plan.pos == above && plan.state == stalk)
    );
    assert!(b.grow_crop(&mut level, &mut ticks, pos, None));
    assert_eq!(level.block_state(pos), stalk);
    assert_eq!(b.block(level.block_state(above)), b.block(stalk));

    // The same random tick grows an ordinary sapling without either soil answer.
    level.set_raw(above, b.air());
    level.set_raw(pos, sapling);
    level.set_raw(ground, sand);
    level.also_supports = None;
    level.soil = None;
    *level.random() = LegacyRandom::new(0);
    b.random_tick(&mut level, &mut ticks, pos);
    assert_eq!(level.block_state(pos), stalk);
    assert_eq!(b.block(level.block_state(above)), b.block(stalk));
}

#[test]
#[ignore = "daily"]
fn mushroom_spread_asks_for_the_spreading_state_but_still_checks_light_and_space() {
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let mushroom = state("minecraft:red_mushroom");
    let planter = state("minecraft:stone_slab");
    let mycelium = state("minecraft:mycelium");
    let pos = BlockPos::new(6, 64, 6);
    // Seed 73 takes the spread branch and the last offset is (1, 0, 0).
    let target = pos.offset(1, 0, 0);
    let ground = target.offset(0, -1, 0);
    let spread = |soil, answer: Option<bool>, light, occupied| {
        let mut ticks = Ticks::new(0);
        ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
        let mut level = Soil::new(b);
        *level.random() = LegacyRandom::new(73);
        level.inner.sky_light = Some(light);
        level.set_raw(pos, mushroom);
        level.set_raw(ground, soil);
        level.set_raw(target, occupied);
        level.soil = answer.map(|allow| (mushroom, soil, ground, allow));
        b.random_tick(&mut level, &mut ticks, pos);
        level.block_state(target)
    };
    assert_eq!(spread(planter, None, 12, b.air()), b.air());
    assert_eq!(spread(planter, Some(true), 12, b.air()), mushroom);
    assert_eq!(spread(planter, Some(true), 13, b.air()), b.air());
    assert_eq!(spread(planter, Some(true), 0, mycelium), mycelium);
    assert_eq!(spread(mycelium, None, 15, b.air()), mushroom);
    assert_eq!(spread(mycelium, Some(false), 15, b.air()), b.air());
}

#[test]
#[ignore = "daily"]
fn declared_growing_plant_pairs_survive_and_pop_in_both_directions() {
    let f = fixture();
    let root = crate::test_prepared::mandatory_prepared_root("block-behaviours.json");
    let mut b = Behaviours::load(&f.registry, &root).expect("behaviours");
    let id = |name: &str| b.block(f.registry.default_state(name).expect(name));
    let stone = f.registry.default_state("minecraft:stone").unwrap();
    let air = b.air();
    let down_head = id("minecraft:weeping_vines");
    let down_body = id("minecraft:twisting_vines_plant");
    let up_head = id("minecraft:twisting_vines");
    let up_body = id("minecraft:weeping_vines_plant");
    let kelp_head = id("minecraft:kelp");
    let kelp_body = id("minecraft:kelp_plant");

    let set_family =
        |b: &mut Behaviours, head: BlockId, body: BlockId, direction: Direction, kelp: bool| {
            for block in [head, body] {
                let data = &mut b.blocks[block.0 as usize];
                data.growth_direction = direction;
                data.growing_plant_head = Some(head);
                data.growing_plant_body = Some(body);
                data.growing_plant_kelp = kelp;
            }
        };
    set_family(&mut b, down_head, down_body, Direction::Down, false);
    set_family(&mut b, up_head, up_body, Direction::Up, false);

    let mut level = TestLevel::new(&b);
    let mut ticks = Ticks::new(0);
    ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();

    for (head, body, direction, x) in [
        (up_head, up_body, Direction::Up, 2),
        (down_head, down_body, Direction::Down, 6),
    ] {
        let (support_pos, head_pos, body_pos) = if direction == Direction::Up {
            (
                BlockPos::new(x, 1, 2),
                BlockPos::new(x, 2, 2),
                BlockPos::new(x, 3, 2),
            )
        } else {
            (
                BlockPos::new(x, 5, 2),
                BlockPos::new(x, 4, 2),
                BlockPos::new(x, 3, 2),
            )
        };
        level.set_raw(support_pos, stone);
        level.set_raw(head_pos, b.table.default_state(head));
        level.set_raw(body_pos, b.table.default_state(body));
        let head_state = level.block_state(head_pos);
        let body_state = level.block_state(body_pos);
        assert!(b.can_survive(&mut level, &mut ticks, head_pos, head_state));
        assert!(b.can_survive(&mut level, &mut ticks, body_pos, body_state));

        b.set_block(&mut level, &mut ticks, support_pos, air, flags::UPDATE_ALL);
        // `GrowingPlantBlock.tick`: the head pops a tick later, and its body a tick after it.
        for _ in 0..2 {
            level.time += 1;
            ticks.begin_handling_tick();
            b.tick_scheduled(&mut level, &mut ticks);
            ticks.end_handling_tick();
        }
        assert_eq!(
            level.block_state(head_pos),
            air,
            "head should pop: {direction:?}"
        );
        assert_eq!(
            level.block_state(body_pos),
            air,
            "body should pop: {direction:?}"
        );
    }

    let forbidden_support = (0..b.table.block_count())
        .map(|n| BlockId(n as u16))
        .find(|block| {
            b.tags.cannot_support_kelp.contains(*block)
                && b.is_face_sturdy(b.table.default_state(*block), Direction::Up)
        })
        .expect("the vanilla cannot_support_kelp tag has a sturdy support block");
    let forbidden_state = b.table.default_state(forbidden_support);
    let support_pos = BlockPos::new(10, 1, 2);
    let head_pos = BlockPos::new(10, 2, 2);
    level.set_raw(support_pos, forbidden_state);
    level.set_raw(head_pos, b.table.default_state(kelp_head));
    let head_state = level.block_state(head_pos);

    set_family(&mut b, kelp_head, kelp_body, Direction::Up, false);
    assert!(
        b.can_survive(&mut level, &mut ticks, head_pos, head_state),
        "a declared family with kelp=false must allow tagged supports"
    );

    set_family(&mut b, kelp_head, kelp_body, Direction::Up, true);
    assert!(
        !b.can_survive(&mut level, &mut ticks, head_pos, head_state),
        "kelp-like custom families must reject tagged supports"
    );

    for block in [kelp_head, kelp_body] {
        let data = &mut b.blocks[block.0 as usize];
        data.growing_plant_head = None;
        data.growing_plant_body = None;
        data.growing_plant_kelp = false;
    }
    assert!(
        !b.can_survive(&mut level, &mut ticks, head_pos, head_state),
        "vanilla kelp must keep its class-based support restriction"
    );
}
