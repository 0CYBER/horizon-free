//! Behaviour tests over an in-memory level. Those that go through [`fixture`]
//! need the prepared client resources and panic naming the missing path when
//! they are absent, so they are `#[ignore = "daily"]`.
use super::*;
use crate::chunk::BlockState;
use horizon_core::random::RandomSource;
use horizon_core::ticks::TickPriority;
use std::cell::RefCell;
use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
};
pub(super) struct Fixture {
    pub(super) registry: BlockRegistry,
    pub(super) behaviours: Behaviours,
}
pub(super) fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let root = crate::test_prepared::mandatory_prepared_root("block-behaviours.json");
        let registry = data::load_registry(&root).expect("registry");
        let behaviours = Behaviours::load(&registry, &root).expect("behaviours");
        Fixture {
            registry,
            behaviours,
        }
    })
}
pub(crate) struct TestLevel {
    blocks: HashMap<BlockPos, BlockStateId>,
    air: BlockStateId,
    random: LegacyRandom,
    pub time: i64,
    pub day_time: i64,
    pub events: Vec<LevelEvent>,
    pub block_light: HashMap<BlockPos, i32>,
    /// `getBrightness(SKY, pos)` everywhere; `None` is 15, full daylight.
    pub sky_light: Option<i32>,
    /// `Level.isClientSide`.
    pub client_side: bool,
    pub cake_answer: Option<bool>,
    pub cake_asks: std::cell::Cell<u32>,
    pub tick_ready: bool,
    pub block_events_ready: bool,
    /// Positions that refuse fluids, fire and piston moves, as a land claim would.
    pub guarded: HashSet<BlockPos>,
    /// `fluid_place_block` cancels every block a fluid makes.
    pub refuse_fluid_blocks: bool,
    /// The states `template_suppressed` names: blocks of a mod that is off.
    pub suppressed: HashSet<BlockStateId>,
    /// Positions passed to `send_block_updated`.
    pub sent_block_updates: Vec<BlockPos>,
    /// How many times `allow_fluid_tick` was asked.
    pub fluid_asks: std::cell::Cell<u32>,
    /// What `adjust_signal` answers at a position: the weak and direct signal,
    /// and the only direction they go in, if any.
    pub signals: HashMap<BlockPos, (i32, i32, Option<Direction>)>,
    /// Overrides the conductor check for individual signal queries.
    pub weak_power: HashMap<BlockPos, bool>,
    pub weak_power_directions: std::cell::RefCell<Vec<Direction>>,
    /// What `adjust_analog_output` answers at a position, for the states in
    /// `analog_states` (`adjust_has_analog_output`).
    pub analog: HashMap<BlockPos, i32>,
    pub analog_states: HashSet<BlockStateId>,
    /// What `adjust_should_redstone_wire_connect_to` answers at a position: whether
    /// redstone wire connects there.
    pub wire_connect: HashMap<BlockPos, bool>,
    /// A mod's `IsSignalSource` listener: the answer for each state it is asked about.
    pub signal_source: Option<Box<dyn Fn(BlockStateId) -> bool>>,
    /// What `adjust_connects_to` answers for a kind of connection and a
    /// neighbour state: whether the fence, wall or bars connect toward it.
    pub connect: HashMap<(ConnectionKind, BlockStateId), bool>,
    /// The kinds and directions `adjust_connects_to` was asked about.
    pub connection_asks: std::cell::RefCell<Vec<(ConnectionKind, Direction)>>,
    /// What `before_fire_odds` answers for a state, from one face or, keyed `None`, from any.
    pub fire_asks: std::cell::RefCell<Vec<(BlockStateId, BlockPos, Direction)>>,
    pub source_asks: std::cell::RefCell<Vec<(BlockStateId, BlockPos)>>,
    pub lava_asks: std::cell::RefCell<Vec<(BlockStateId, BlockPos, Direction)>>,
    pub caught_states: Vec<BlockStateId>,
    pub fire_odds: HashMap<(BlockStateId, Option<Direction>), (i32, i32)>,
    /// What `before_is_fire_source` and `before_ignited_by_lava` answer for a state.
    pub fire_sources: HashMap<BlockStateId, bool>,
    pub lava_ignites: HashMap<BlockStateId, bool>,
    /// Positions where `allow_block_burn` refuses, as a `block_burn` listener would.
    pub unburnable: HashSet<BlockPos>,
    /// Entities `allow_big_dripleaf_tilt` refuses, as a `big_dripleaf_tilt` listener would, and
    /// every ask: position, tilt and entity.
    pub light_feet: HashSet<u32>,
    pub tilt_asks: std::cell::RefCell<Vec<(BlockPos, &'static str, u32)>>,
    /// Every `on_caught_fire`: position, old state, face and the level events before it.
    pub caught_fire: Vec<(BlockPos, BlockStateId, Direction, usize)>,
    /// What `before_smoke_source` answers for a state.
    pub smoke_sources: HashMap<BlockStateId, bool>,
    /// What `recheck_container_openers` answers at a position: the opener
    /// count before and after the recount.
    pub openers: HashMap<BlockPos, (i32, i32)>,
    /// Every position whose container openers were recounted, in order.
    pub opener_rechecks: Vec<BlockPos>,
    /// What `note_block_play` answers: the instrument index and note it
    /// plays instead, or None to stop the note.
    pub note_answer: Option<Option<(u8, i32)>>,
    /// `by_player` of every note the level was asked about, in order.
    pub note_players: std::cell::RefCell<Vec<bool>>,
    /// `allow_portal_spawn` refuses every portal.
    pub refuse_portals: bool,
    /// `ShulkerBoxBlockEntity.isClosed` at a position: `true` for a shut lid,
    /// `false` for an open box. Positions not listed have no block entity.
    pub shulker_closed: HashMap<BlockPos, bool>,
    pub shulker_progress: HashMap<BlockPos, f32>,
    /// The containers `container_open` reports as open.
    pub opened: HashSet<BlockPos>,
    /// `Level.getWorldBorder`, for `within_world_border`: centred on the
    /// origin at vanilla's default size unless a test moves it.
    pub border: horizon_core::geometry::border::BorderGeometry,
    /// Entity boxes `count_entities` reports, as the game level's trigger boxes.
    pub entity_boxes: Vec<Aabb>,
    /// `Level.getGameRules`.
    pub rules: GameRules,
    /// Positions whose block entity is a container (`block_entity_is_container`).
    pub containers: HashSet<BlockPos>,
    /// What `creaking_active` samples at every position; None reads the
    /// built-in day timeline's window.
    pub creaking_active: Option<bool>,
    /// `server.toml` `[exploits] disable_rail_duplication`.
    pub disable_rail_duplication: bool,
    /// `server.toml` `[exploits] disable_carpet_duplication`.
    pub disable_carpet_duplication: bool,
    /// `server.toml` `[exploits] disable_tnt_duplication`.
    pub disable_tnt_duplication: bool,
}
impl TestLevel {
    pub(super) fn new(b: &Behaviours) -> Self {
        Self {
            blocks: HashMap::new(),
            air: b.air(),
            random: LegacyRandom::new(42),
            signals: HashMap::new(),
            weak_power: HashMap::new(),
            weak_power_directions: std::cell::RefCell::new(Vec::new()),
            connection_asks: std::cell::RefCell::new(Vec::new()),
            analog: HashMap::new(),
            analog_states: HashSet::new(),
            wire_connect: HashMap::new(),
            signal_source: None,
            connect: HashMap::new(),
            cake_answer: None,
            cake_asks: Default::default(),
            time: 0,
            day_time: 0,
            events: Vec::new(),
            block_light: HashMap::new(),
            sky_light: None,
            client_side: false,
            tick_ready: true,
            block_events_ready: true,
            guarded: HashSet::new(),
            refuse_fluid_blocks: false,
            suppressed: HashSet::new(),
            sent_block_updates: Vec::new(),
            fluid_asks: Default::default(),
            fire_asks: Default::default(),
            source_asks: Default::default(),
            lava_asks: Default::default(),
            caught_states: Vec::new(),
            fire_odds: HashMap::new(),
            fire_sources: HashMap::new(),
            lava_ignites: HashMap::new(),
            unburnable: HashSet::new(),
            light_feet: HashSet::new(),
            tilt_asks: Default::default(),
            caught_fire: Vec::new(),
            smoke_sources: HashMap::new(),
            openers: HashMap::new(),
            opener_rechecks: Vec::new(),
            note_answer: None,
            note_players: std::cell::RefCell::new(Vec::new()),
            refuse_portals: false,
            shulker_closed: HashMap::new(),
            shulker_progress: HashMap::new(),
            opened: HashSet::new(),
            border: horizon_core::geometry::border::BorderGeometry::new(
                [0.0, 0.0],
                5.999_996_8e7,
                29_999_984,
            )
            .unwrap(),
            entity_boxes: Vec::new(),
            rules: GameRules::default(),
            containers: HashSet::new(),
            creaking_active: None,
            disable_rail_duplication: false,
            disable_carpet_duplication: false,
            disable_tnt_duplication: false,
        }
    }
}
impl crate::level::BlockEntityNeighbors for TestLevel {}
impl LevelAccess for TestLevel {
    fn game_rules(&self) -> GameRules {
        self.rules
    }
    fn disable_rail_duplication(&self) -> bool {
        self.disable_rail_duplication
    }
    fn disable_carpet_duplication(&self) -> bool {
        self.disable_carpet_duplication
    }
    fn disable_tnt_duplication(&self) -> bool {
        self.disable_tnt_duplication
    }
    fn cake_can_eat(&self, vanilla: bool) -> bool {
        self.cake_asks.set(self.cake_asks.get() + 1);
        self.cake_answer.unwrap_or(vanilla)
    }
    fn within_world_border(&self, pos: BlockPos) -> bool {
        self.border
            .is_within_bounds(f64::from(pos.x), f64::from(pos.z), 0.0)
    }
    fn should_tick_blocks_at(&self, _chunk: ChunkPos) -> bool {
        self.block_events_ready
    }
    fn is_ticking_chunk(&self, _chunk: ChunkPos) -> bool {
        self.tick_ready
    }
    fn container_open(&self, pos: BlockPos) -> bool {
        self.opened.contains(&pos)
    }
    fn block_entity_is_container(&self, pos: BlockPos) -> bool {
        self.containers.contains(&pos)
    }
    fn recheck_container_openers(&mut self, pos: BlockPos) -> Option<(i32, i32)> {
        self.opener_rechecks.push(pos);
        self.openers.get(&pos).copied()
    }
    fn shulker_is_closed(&self, pos: BlockPos) -> Option<bool> {
        self.shulker_closed.get(&pos).copied()
    }
    fn shulker_lid_progress(&self, pos: BlockPos) -> Option<f32> {
        self.shulker_progress.get(&pos).copied()
    }
    fn adjust_has_analog_output(&self, state: BlockStateId, vanilla: bool) -> bool {
        vanilla || self.analog_states.contains(&state)
    }
    fn has_weak_power_hook(&self) -> bool {
        !self.weak_power.is_empty()
    }
    fn adjust_should_check_weak_power(
        &self,
        pos: BlockPos,
        _state: BlockStateId,
        direction: Direction,
        vanilla: bool,
    ) -> bool {
        self.weak_power_directions.borrow_mut().push(direction);
        self.weak_power.get(&pos).copied().unwrap_or(vanilla)
    }
    fn has_signal_source_hook(&self) -> bool {
        self.signal_source.is_some()
    }
    fn adjust_signal_source(&self, state: BlockStateId, vanilla: bool) -> bool {
        self.signal_source
            .as_ref()
            .map_or(vanilla, |listener| listener(state))
    }
    fn has_redstone_wire_connection_hook(&self) -> bool {
        !self.wire_connect.is_empty()
    }
    fn adjust_should_redstone_wire_connect_to(
        &self,
        pos: BlockPos,
        _state: BlockStateId,
        _direction: Option<Direction>,
        vanilla: bool,
    ) -> bool {
        self.wire_connect.get(&pos).copied().unwrap_or(vanilla)
    }
    fn has_connection_hook(&self) -> bool {
        !self.connect.is_empty()
    }
    fn adjust_connects_to(
        &self,
        kind: ConnectionKind,
        _pos: BlockPos,
        _state: BlockStateId,
        neighbour: BlockStateId,
        direction: Direction,
        _face_solid: bool,
        vanilla: bool,
    ) -> bool {
        self.connection_asks.borrow_mut().push((kind, direction));
        self.connect
            .get(&(kind, neighbour))
            .copied()
            .unwrap_or(vanilla)
    }
    fn adjust_analog_output(
        &self,
        pos: BlockPos,
        _state: BlockStateId,
        _direction: Direction,
        vanilla: i32,
    ) -> i32 {
        self.analog.get(&pos).copied().unwrap_or(vanilla)
    }
    fn adjust_signal(
        &self,
        pos: BlockPos,
        _state: BlockStateId,
        direction: Direction,
        direct: bool,
        vanilla: i32,
    ) -> i32 {
        match self.signals.get(&pos) {
            Some((_, _, Some(only))) if *only != direction => 0,
            Some((weak, strong, _)) => {
                if direct {
                    *strong
                } else {
                    *weak
                }
            }
            None => vanilla,
        }
    }
    fn is_client_side(&self) -> bool {
        self.client_side
    }
    fn count_entities(&self, area: Aabb, _query: EntityQuery) -> usize {
        self.entity_boxes
            .iter()
            .filter(|b| area.intersects(**b))
            .count()
    }
    fn block_state(&self, pos: BlockPos) -> BlockStateId {
        self.blocks.get(&pos).copied().unwrap_or(self.air)
    }
    fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
        Some(self.blocks.insert(pos, state).unwrap_or(self.air))
    }
    fn send_block_updated(&mut self, pos: BlockPos) {
        self.sent_block_updates.push(pos);
    }
    fn is_loaded(&self, _pos: BlockPos) -> bool {
        true
    }
    fn random(&mut self) -> &mut LegacyRandom {
        &mut self.random
    }
    fn game_time(&self) -> i64 {
        self.time
    }
    fn day_time(&self) -> i64 {
        self.day_time
    }
    fn creaking_active(&self, _pos: BlockPos) -> Option<bool> {
        self.creaking_active
    }
    fn block_light(&self, pos: BlockPos) -> i32 {
        self.block_light.get(&pos).copied().unwrap_or(0)
    }
    fn sky_light(&self, _pos: BlockPos) -> i32 {
        self.sky_light.unwrap_or(15)
    }
    fn emit(&mut self, event: LevelEvent) {
        self.events.push(event);
    }
    fn allow_fluid_tick(&self, pos: BlockPos, _fluid: &'static str) -> bool {
        self.fluid_asks.set(self.fluid_asks.get() + 1);
        !self.guarded.contains(&pos)
    }
    fn template_suppressed(&self, state: BlockStateId) -> bool {
        self.suppressed.contains(&state)
    }
    fn allow_spread(&self, _kind: Spread, _from: BlockPos, to: BlockPos) -> bool {
        !self.guarded.contains(&to)
    }
    fn fluid_place_block(
        &self,
        _pos: BlockPos,
        _liquid_pos: BlockPos,
        state: BlockStateId,
    ) -> Option<BlockStateId> {
        (!self.refuse_fluid_blocks).then_some(state)
    }
    fn allow_piston_move(
        &self,
        _piston: BlockPos,
        direction: Direction,
        _extending: bool,
        push: &[BlockPos],
        destroy: &[BlockPos],
    ) -> bool {
        !push
            .iter()
            .flat_map(|&p| [p, update::rel(p, direction)])
            .chain(destroy.iter().copied())
            .any(|p| self.guarded.contains(&p))
    }
    fn before_fire_odds(
        &self,
        state: BlockStateId,
        pos: BlockPos,
        face: Direction,
        odds: &mut Option<(i32, i32)>,
    ) {
        self.fire_asks.borrow_mut().push((state, pos, face));
        let answer = self.fire_odds.get(&(state, Some(face)));
        let answer = answer.or_else(|| self.fire_odds.get(&(state, None)));
        if let Some(&answer) = answer {
            *odds = Some(answer);
        }
    }
    fn before_is_fire_source(&self, state: BlockStateId, pos: BlockPos, source: &mut Option<bool>) {
        self.source_asks.borrow_mut().push((state, pos));
        *source = self.fire_sources.get(&state).copied();
    }
    fn before_ignited_by_lava(
        &self,
        state: BlockStateId,
        pos: BlockPos,
        face: Direction,
        ignites: &mut Option<bool>,
    ) {
        self.lava_asks.borrow_mut().push((state, pos, face));
        *ignites = self.lava_ignites.get(&state).copied();
    }
    fn allow_block_burn(&self, pos: BlockPos) -> bool {
        !self.unburnable.contains(&pos)
    }
    fn allow_big_dripleaf_tilt(
        &self,
        pos: BlockPos,
        _: BlockStateId,
        tilt: &'static str,
        entity: u32,
    ) -> bool {
        self.tilt_asks.borrow_mut().push((pos, tilt, entity));
        !self.light_feet.contains(&entity)
    }
    fn on_caught_fire(
        &mut self,
        _: &mut Ticks,
        state: BlockStateId,
        pos: BlockPos,
        face: Direction,
    ) {
        let before = self.events.len();
        self.caught_states.push(self.block_state(pos));
        self.caught_fire.push((pos, state, face, before));
    }
    fn before_smoke_source(&self, state: BlockStateId, smoke: &mut Option<bool>) {
        if let Some(&answer) = self.smoke_sources.get(&state) {
            *smoke = Some(answer);
        }
    }
    fn note_block_play(
        &self,
        _pos: BlockPos,
        by_player: bool,
        instrument: &mut u8,
        note: &mut i32,
    ) -> bool {
        self.note_players.borrow_mut().push(by_player);
        match self.note_answer {
            None => true,
            Some(None) => false,
            Some(Some((i, n))) => {
                (*instrument, *note) = (i, n);
                true
            }
        }
    }
    fn allow_portal_spawn(
        &self,
        _pos: BlockPos,
        _state: BlockStateId,
        _shape: &PortalShape,
    ) -> bool {
        !self.refuse_portals
    }
}
pub(super) struct World<'f> {
    f: &'f Fixture,
    pub(super) level: TestLevel,
    pub(super) ticks: Ticks,
}
impl<'f> World<'f> {
    pub(super) fn new(f: &'f Fixture) -> Self {
        let mut ticks = Ticks::new(0);
        for x in -4..4 {
            for z in -4..4 {
                ticks.add_empty_chunk(ChunkPos::new(x, z)).unwrap();
            }
        }
        Self {
            level: TestLevel::new(&f.behaviours),
            f,
            ticks,
        }
    }
    pub(super) fn b(&self) -> &'f Behaviours {
        &self.f.behaviours
    }
    pub(super) fn id(&self, name: &str, props: &[(&str, &str)]) -> BlockStateId {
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
    pub(super) fn set(&mut self, pos: BlockPos, state: BlockStateId) -> bool {
        self.f.behaviours.set_block(
            &mut self.level,
            &mut self.ticks,
            pos,
            state,
            flags::UPDATE_ALL,
        )
    }
    /// Raw storage write without updates (world generation).
    pub(super) fn put(&mut self, pos: BlockPos, state: BlockStateId) {
        self.level.blocks.insert(pos, state);
    }
    pub(super) fn get(&self, pos: BlockPos) -> BlockStateId {
        self.level.block_state(pos)
    }
    fn name(&self, pos: BlockPos) -> String {
        let state = self.f.registry.state(self.get(pos)).unwrap();
        let props: Vec<String> = state
            .properties
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        format!(
            "{}[{}]",
            state.name.trim_start_matches("minecraft:"),
            props.join(",")
        )
    }
    fn prop(&self, pos: BlockPos, key: &str) -> String {
        self.f
            .registry
            .state(self.get(pos))
            .unwrap()
            .properties
            .get(key)
            .cloned()
            .unwrap_or_default()
    }
    pub(super) fn tick(&mut self) {
        self.level.time += 1;
        self.ticks.begin_handling_tick();
        self.f
            .behaviours
            .tick_scheduled(&mut self.level, &mut self.ticks);
        self.ticks.end_handling_tick();
    }
    /// Scheduled ticks, block events and block entities, as `ServerLevel.tick`:
    /// the ticks and the events inside `handlingTick` (ServerLevel.java:360,
    /// :412), the block entities below it (:455).
    fn full_tick(&mut self) {
        self.level.time += 1;
        self.ticks.begin_handling_tick();
        self.f
            .behaviours
            .tick_scheduled(&mut self.level, &mut self.ticks);
        self.f
            .behaviours
            .run_block_events(&mut self.level, &mut self.ticks);
        self.ticks.end_handling_tick();
        self.f
            .behaviours
            .tick_block_entities(&mut self.level, &mut self.ticks);
    }
    pub(super) fn floor(&mut self, y: i32, radius: i32, block: &str) {
        let state = self.id(block, &[]);
        for x in -radius..=radius {
            for z in -radius..=radius {
                self.put(BlockPos::new(x, y, z), state);
            }
        }
    }
}
macro_rules! world {
    () => {{
        let f = fixture();
        World::new(f)
    }};
}
// Only for adapters that leave the basic block, time and random operations unchanged.
macro_rules! forward_level_access {
    () => {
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
    };
}

#[test]
#[ignore = "daily"]
fn block_observation_follows_successful_commits_only() {
    #[derive(Debug, PartialEq)]
    enum Observation {
        Block(BlockPos, BlockStateId, BlockStateId),
        Neighbor,
    }
    struct Observer {
        inner: TestLevel,
        loaded: bool,
        seen: RefCell<Vec<Observation>>,
    }
    impl crate::level::BlockEntityNeighbors for Observer {}
    impl LevelAccess for Observer {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.inner.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.inner.set_raw(pos, state)
        }
        fn is_loaded(&self, _pos: BlockPos) -> bool {
            self.loaded
        }
        fn random(&mut self) -> &mut LegacyRandom {
            self.inner.random()
        }
        fn game_time(&self) -> i64 {
            self.inner.game_time()
        }
        fn observe_block_changed(&self, pos: BlockPos, old: BlockStateId, new: BlockStateId) {
            assert_eq!(self.block_state(pos), new);
            self.seen
                .borrow_mut()
                .push(Observation::Block(pos, old, new));
        }
        fn observe_neighbor_changed(
            &mut self,
            _: &mut Ticks,
            _: BlockPos,
            _: BlockStateId,
            _: BlockId,
            _: bool,
        ) -> bool {
            self.seen.borrow_mut().push(Observation::Neighbor);
            false
        }
    }
    let f = fixture();
    let b = &f.behaviours;
    let mut level = Observer {
        inner: TestLevel::new(b),
        loaded: true,
        seen: RefCell::new(Vec::new()),
    };
    let mut ticks = Ticks::new(0);
    let pos = BlockPos::new(0, 80, 0);
    let stone = f.registry.default_state("minecraft:stone").unwrap();
    assert!(b.set_block(&mut level, &mut ticks, pos, stone, flags::UPDATE_ALL));
    let seen = level.seen.borrow();
    assert_eq!(seen[0], Observation::Block(pos, b.air(), stone));
    assert!(seen[1..].contains(&Observation::Neighbor));
    drop(seen);
    level.seen.borrow_mut().clear();
    assert!(!b.set_block(&mut level, &mut ticks, pos, stone, flags::UPDATE_ALL));
    level.loaded = false;
    assert!(!b.set_block(&mut level, &mut ticks, pos, b.air(), flags::UPDATE_ALL));
    level.loaded = true;
    assert!(!b.set_block(
        &mut level,
        &mut ticks,
        BlockPos::new(0, 320, 0),
        stone,
        flags::UPDATE_ALL
    ));
    assert!(level.seen.borrow().is_empty());
    assert!(b.set_block(&mut level, &mut ticks, pos, b.air(), flags::UPDATE_ALL));
    assert_eq!(
        level.seen.borrow()[0],
        Observation::Block(pos, stone, b.air())
    );
}

/// `LevelReader.getMaxLocalRawBrightness`: 15 outside the +-30,000,000 gate,
/// where no chunk is there to answer, and the raw brightness inside it. With
/// the sky light at 0 the two answers differ, so the gate is what is measured.
#[test]
#[ignore = "daily"]
fn max_local_raw_brightness_is_full_outside_the_gate() {
    let f = fixture();
    let b = &f.behaviours;
    let mut level = TestLevel::new(b);
    level.sky_light = Some(0);
    let mut ticks = Ticks::new(0);
    let sim = b.sim(&mut level, &mut ticks);
    let at = |x: i32, z: i32| sim.max_local_raw_brightness(BlockPos::new(x, 64, z));
    // `x >= -30000000 && z >= -30000000 && x < 30000000 && z < 30000000`.
    assert_eq!((at(-30_000_000, 0), at(29_999_999, 0)), (0, 0));
    assert_eq!((at(-30_000_001, 0), at(30_000_000, 0)), (15, 15));
    assert_eq!((at(0, -30_000_000), at(0, 29_999_999)), (0, 0));
    assert_eq!((at(0, -30_000_001), at(0, 30_000_000)), (15, 15));
}

#[test]
#[ignore = "daily"]
fn neighbor_observation_follows_dispatch_order() {
    struct Observer {
        inner: TestLevel,
        seen: RefCell<Vec<(BlockPos, BlockStateId, BlockId, bool)>>,
    }
    impl crate::level::BlockEntityNeighbors for Observer {}
    impl LevelAccess for Observer {
        forward_level_access!();
        fn observe_neighbor_changed(
            &mut self,
            _: &mut Ticks,
            pos: BlockPos,
            state: BlockStateId,
            changed: BlockId,
            moved: bool,
        ) -> bool {
            assert_eq!(self.block_state(pos), state);
            self.seen.borrow_mut().push((pos, state, changed, moved));
            false
        }
    }
    let f = fixture();
    let b = &f.behaviours;
    let mut level = Observer {
        inner: TestLevel::new(b),
        seen: RefCell::new(Vec::new()),
    };
    let mut ticks = Ticks::new(0);
    let changed = b.table.block_by_name("minecraft:stone").unwrap();
    b.update_neighbors_at(&mut level, &mut ticks, BlockPos::new(0, 0, 0), changed);
    let expected = [
        (-1, 0, 0),
        (1, 0, 0),
        (0, -1, 0),
        (0, 1, 0),
        (0, 0, -1),
        (0, 0, 1),
    ];
    let actual = level.seen.borrow();
    assert_eq!(actual.len(), expected.len());
    for (event, (x, y, z)) in actual.iter().zip(expected) {
        assert_eq!(*event, (BlockPos::new(x, y, z), b.air(), changed, false));
    }
    drop(actual);
    b.sim(&mut level, &mut ticks)
        .neighbor_changed(b.air(), BlockPos::new(3, 4, 5), changed, true);
    assert_eq!(
        level.seen.borrow().last(),
        Some(&(BlockPos::new(3, 4, 5), b.air(), changed, true))
    );
}
/// A level that hears every `neighborChanged`, and answers `affectNeighborsAfterRemoval` for a
/// mod's part with three requests when `asks`.
struct Asker {
    inner: TestLevel,
    seen: std::cell::RefCell<Vec<BlockPos>>,
    asks: bool,
}
impl crate::level::BlockEntityNeighbors for Asker {}
impl LevelAccess for Asker {
    forward_level_access!();
    fn observe_neighbor_changed(
        &mut self,
        _: &mut Ticks,
        pos: BlockPos,
        _: BlockStateId,
        _: BlockId,
        _: bool,
    ) -> bool {
        self.seen.borrow_mut().push(pos);
        false
    }
    fn affect_neighbors_after_removal(
        &self,
        _: BlockPos,
        _: BlockStateId,
        _: bool,
        updates: &mut Vec<horizon_core::neighbour_update::NeighbourUpdate>,
    ) {
        if self.asks {
            updates.extend([
                horizon_core::neighbour_update::NeighbourUpdate::NeighboursExcept(Direction::Up),
                horizon_core::neighbour_update::NeighbourUpdate::OutputSignal,
                horizon_core::neighbour_update::NeighbourUpdate::Neighbours,
            ]);
        }
    }
}
/// The positions told of a neighbour change when `state` is removed from the origin.
fn removal_notices(f: &Fixture, state: BlockStateId, asks: bool) -> Vec<BlockPos> {
    let b = &f.behaviours;
    let mut level = Asker {
        inner: TestLevel::new(b),
        seen: Default::default(),
        asks,
    };
    let mut ticks = Ticks::new(0);
    b.sim(&mut level, &mut ticks)
        .affect_neighbors_after_removal(state, BlockPos::new(0, 0, 0), false);
    level.seen.into_inner()
}

#[test]
#[ignore = "daily"]
fn a_part_asks_for_neighbour_updates_in_the_order_it_asked() {
    let f = fixture();
    let stone = f.registry.default_state("minecraft:stone").unwrap();
    let at = |x, y, z| BlockPos::new(x, y, z);
    // Stone has no updates of its own: five neighbours without the one above, no comparator to
    // hear the output signal, then all six.
    assert_eq!(
        removal_notices(f, stone, true),
        [
            at(-1, 0, 0),
            at(1, 0, 0),
            at(0, -1, 0),
            at(0, 0, -1),
            at(0, 0, 1),
            at(-1, 0, 0),
            at(1, 0, 0),
            at(0, -1, 0),
            at(0, 1, 0),
            at(0, 0, -1),
            at(0, 0, 1),
        ]
    );
}

#[test]
#[ignore = "daily"]
fn a_parts_updates_follow_the_blocks_own_as_an_override_calling_super() {
    let f = fixture();
    // A powered lever tells its neighbours when removed: those come first, the part's after.
    let lever = f
        .registry
        .resolve(&BlockState {
            name: "minecraft:lever".into(),
            properties: [("face", "wall"), ("facing", "east"), ("powered", "true")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into(),
        })
        .unwrap();
    let own = removal_notices(f, lever, false);
    let both = removal_notices(f, lever, true);
    assert!(!own.is_empty());
    assert_eq!(both[..own.len()], own);
    assert_eq!(both.len(), own.len() + 11);
    assert_eq!(
        both[own.len()..],
        removal_notices(
            f,
            f.registry.default_state("minecraft:stone").unwrap(),
            true
        )
    );
}

#[test]
#[ignore = "daily"]
fn block_update_notifications_follow_client_and_invisible_flags() {
    struct Level {
        inner: TestLevel,
        client: bool,
        notifications: usize,
    }
    impl crate::level::BlockEntityNeighbors for Level {}
    impl LevelAccess for Level {
        forward_level_access!();
        fn is_client_side(&self) -> bool {
            self.client
        }
        fn send_block_updated(&mut self, _: BlockPos) {
            self.notifications += 1;
        }
    }
    let f = fixture();
    let stone = f.registry.default_state("minecraft:stone").unwrap();
    let pos = BlockPos::new(0, 1, 0);
    for (client, flags, expected) in [
        (false, 0, 0),
        (false, flags::UPDATE_CLIENTS, 1),
        (false, flags::UPDATE_CLIENTS | flags::UPDATE_INVISIBLE, 1),
        (true, flags::UPDATE_CLIENTS, 1),
        (true, flags::UPDATE_CLIENTS | flags::UPDATE_INVISIBLE, 0),
    ] {
        let mut level = Level {
            inner: TestLevel::new(&f.behaviours),
            client,
            notifications: 0,
        };
        assert!(
            f.behaviours
                .set_block(&mut level, &mut Ticks::new(0), pos, stone, flags)
        );
        assert_eq!(
            level.notifications, expected,
            "client={client}, flags={flags}"
        );
    }
}

/// Two floating redstone wires in a row, at (1, 64, 0) and (2, 64, 0), and a
/// stone changed at (0, 64, 0) whose neighbours are notified, with `max` as the
/// level's chained neighbour update limit (`None`: the default). A wire breaks
/// when an update reaches it (`RedStoneWireBlock.neighborChanged`, no support
/// below); the second only breaks if the first's removal is allowed to update
/// its own neighbours in turn. Tells which of the two broke.
fn wires_broken_by_updates(f: &Fixture, max: Option<i32>) -> (bool, bool) {
    let mut w = World::new(f);
    if let Some(max) = max {
        w.ticks.set_max_chained_neighbor_updates(max);
    }
    let wire = w.id("redstone_wire", &[]);
    let (first, second) = (BlockPos::new(1, 64, 0), BlockPos::new(2, 64, 0));
    w.put(first, wire);
    w.put(second, wire);
    let stone = w.b().table.block_by_name("minecraft:stone").unwrap();
    w.b()
        .update_neighbors_at(&mut w.level, &mut w.ticks, BlockPos::new(0, 64, 0), stone);
    (w.get(first) != wire, w.get(second) != wire)
}

/// `CollectingNeighborUpdater.addAndRun` drops an update as too many only when
/// `maxChainedNeighborUpdates >= 0 && count >= maxChainedNeighborUpdates`, and
/// the count restarts at 0 when a chain ends. The dedicated server's
/// `max-chained-neighbor-updates` is that limit: 0 lets no update through, 1
/// lets the first notification through and drops what it sets off, a negative
/// value is no limit.
#[test]
#[ignore = "daily"]
fn max_chained_neighbor_updates_limits_a_chain_and_a_negative_value_lifts_it() {
    let f = fixture();
    assert_eq!(wires_broken_by_updates(f, None), (true, true), "default");
    assert_eq!(wires_broken_by_updates(f, Some(-1)), (true, true), "-1");
    assert_eq!(wires_broken_by_updates(f, Some(1)), (true, false), "1");
    assert_eq!(wires_broken_by_updates(f, Some(0)), (false, false), "0");
}

/// `CollectingNeighborUpdater.addAndRun` logs once per chain, when the count
/// first passes the limit, naming the position of the first update it drops:
/// `Too many chained neighbor updates. Skipping the rest. First skipped
/// position: 1, 63, 0` (`BlockPos.toShortString`). With the limit 1 the first
/// notification (of the stone's neighbours) is let through and the first wire
/// breaks. Its removal (`RedStoneWireBlock.affectNeighborsAfterRemoval`, run by
/// `LevelChunk.setBlockState` before `Level.setBlock` updates the neighbours)
/// notifies the neighbours of each of its own neighbours in `Direction.values()`
/// order, the one below first: that, at (1, 63, 0), is the first update dropped;
/// the ones after it are dropped without a line.
#[test]
#[ignore = "daily"]
fn passing_max_chained_neighbor_updates_logs_one_error_with_the_first_skipped_position() {
    let f = fixture();
    // The crate's one test logger: this thread's errors only, as the tests run side by side.
    crate::test_log::capture();
    wires_broken_by_updates(f, Some(1));
    let mine: Vec<String> = crate::test_log::with_records(|records| {
        records
            .iter()
            .filter(|(level, _)| *level == log::Level::Error)
            .map(|(_, line)| line.clone())
            .collect()
    });
    assert_eq!(
        mine,
        ["Too many chained neighbor updates. Skipping the rest. First skipped position: 1, 63, 0"]
    );
}

/// `WeatheringCopperChestBlock.randomTick`: a copper chest someone has open
/// skips `changeOverTime` and its draws; a closed one draws (#11378).
#[test]
#[ignore = "daily"]
fn a_viewed_copper_chest_does_not_weather() {
    let f = fixture();
    let mut w = World::new(f);
    let pos = BlockPos::new(0, 64, 0);
    let chest = w.id("copper_chest", &[("type", "single")]);
    w.put(pos, chest);
    let draw = |w: &World| w.level.random.clone().next_long();
    w.level.opened.insert(pos);
    let before = draw(&w);
    f.behaviours.random_tick(&mut w.level, &mut w.ticks, pos);
    assert_eq!(draw(&w), before, "an open chest draws nothing");
    w.level.opened.clear();
    f.behaviours.random_tick(&mut w.level, &mut w.ticks, pos);
    assert_ne!(draw(&w), before, "a closed one rolls changeOverTime");
}

#[test]
#[ignore = "daily"]
fn random_tick_hook_can_change_the_block_and_skip_its_own_tick() {
    use std::cell::Cell;

    struct Grower {
        inner: TestLevel,
        b: &'static Behaviours,
        /// The state the hook sets, if any, and the `setBlock` flags it sets
        /// it with.
        to: Option<BlockStateId>,
        flags: i32,
        handle: bool,
        /// `neighborChanged` calls the hook's writes made.
        notified: Cell<usize>,
        seen: Vec<(BlockPos, BlockStateId)>,
        /// Moves on with every write, as `World::revision` does.
        revision: u64,
    }
    impl crate::level::BlockEntityNeighbors for Grower {}
    impl LevelAccess for Grower {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.inner.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.revision += 1;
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
        fn observe_neighbor_changed(
            &mut self,
            _: &mut Ticks,
            _pos: BlockPos,
            _state: BlockStateId,
            _changed: BlockId,
            _moved: bool,
        ) -> bool {
            self.notified.set(self.notified.get() + 1);
            false
        }
        fn before_random_tick(
            &mut self,
            ticks: &mut Ticks,
            pos: BlockPos,
            state: &mut BlockStateId,
            handled: &mut bool,
        ) {
            assert_eq!(self.block_state(pos), *state);
            self.seen.push((pos, *state));
            // The hook, then the level's part of the contract as `GameLevel`
            // keeps it: re-read the block if the hook wrote.
            let revision = self.revision;
            if let Some(to) = self.to {
                let b = self.b;
                assert!(b.set_block(self, ticks, pos, to, self.flags));
            }
            *handled = self.handle;
            if !*handled && self.revision != revision {
                *state = self.block_state(pos);
            }
        }
    }
    let f = fixture();
    let b = &f.behaviours;
    let wheat = f.registry.default_state("minecraft:wheat").unwrap();
    let grown = b.table.set_int(wheat, b.props.age, 3);
    let next = b.table.set_int(wheat, b.props.age, 4);
    let mut level = Grower {
        inner: TestLevel::new(b),
        b,
        to: Some(grown),
        flags: flags::UPDATE_CLIENTS,
        handle: true,
        notified: Cell::new(0),
        seen: Vec::new(),
        revision: 0,
    };
    let mut ticks = Ticks::new(0);
    let stone = f.registry.default_state("minecraft:stone").unwrap();
    let (low, high) = (BlockPos::new(0, 1, 0), BlockPos::new(4, 1, 0));
    level.set_raw(low, stone);
    level.set_raw(high, wheat);
    let draw = |level: &Grower| level.inner.random.clone().next_long();
    let before = draw(&level);
    b.random_tick(&mut level, &mut ticks, low);
    assert!(level.seen.is_empty());
    b.random_tick(&mut level, &mut ticks, high);
    assert_eq!(level.seen, [(high, wheat)]);
    assert_eq!(level.block_state(high), grown);
    // The crop's own tick never ran: it would have drawn from the random.
    assert_eq!(draw(&level), before);
    // Grown with flag 2, as `CropBlock.randomTick` grows a crop, no
    // neighbour hears of it; with `UPDATE_ALL` the six do.
    assert_eq!(level.notified.get(), 0);
    level.flags = flags::UPDATE_ALL;
    level.set_raw(high, wheat);
    b.random_tick(&mut level, &mut ticks, high);
    assert_eq!(level.block_state(high), grown);
    assert_eq!(level.notified.get(), 6);
    level.flags = flags::UPDATE_CLIENTS;
    // Unhandled and unchanged, the crop ticks as before.
    (level.to, level.handle) = (None, false);
    level.set_raw(high, wheat);
    b.random_tick(&mut level, &mut ticks, high);
    assert_eq!(level.seen.len(), 3);
    assert_ne!(draw(&level), before);
    // Changed but unhandled, the crop ticks as the hook left it: it stays at
    // the hook's age or grows from there, never from the age it had.
    level.to = Some(grown);
    let mut grew = false;
    for _ in 0..1000 {
        level.set_raw(high, wheat);
        b.random_tick(&mut level, &mut ticks, high);
        let now = level.block_state(high);
        assert!(now == grown || now == next, "{now:?}");
        grew |= now == next;
    }
    assert!(grew);
    // Changed into a block that doesn't tick randomly, nothing more runs.
    level.to = Some(stone);
    level.set_raw(high, wheat);
    let before = draw(&level);
    b.random_tick(&mut level, &mut ticks, high);
    assert_eq!(level.block_state(high), stone);
    assert_eq!(draw(&level), before);
}

#[test]
#[ignore = "daily"]
fn tick_block_hook_can_change_the_block_and_skip_its_own_tick() {
    struct Ticked {
        inner: TestLevel,
        b: &'static Behaviours,
        /// The state the hook sets, if any, and the `setBlock` flags it sets
        /// it with.
        to: Option<BlockStateId>,
        flags: i32,
        handle: bool,
        seen: Vec<(BlockPos, BlockStateId)>,
        /// Moves on with every write, as `World::revision` does.
        revision: u64,
    }
    impl crate::level::BlockEntityNeighbors for Ticked {}
    impl LevelAccess for Ticked {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.inner.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.revision += 1;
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
        fn before_tick_block(
            &mut self,
            ticks: &mut Ticks,
            pos: BlockPos,
            state: &mut BlockStateId,
            handled: &mut bool,
        ) {
            assert_eq!(self.block_state(pos), *state);
            self.seen.push((pos, *state));
            // The hook, then the level's part of the contract as `GameLevel`
            // keeps it: re-read the block if the hook wrote.
            let revision = self.revision;
            if let Some(to) = self.to {
                let b = self.b;
                assert!(b.set_block(self, ticks, pos, to, self.flags));
            }
            *handled = self.handle;
            if !*handled && self.revision != revision {
                *state = self.block_state(pos);
            }
        }
    }
    let f = fixture();
    let b = &f.behaviours;
    let target = f.registry.default_state("minecraft:target").unwrap();
    let powered = b.table.set_int(target, b.props.power, 15);
    let to = b.table.set_int(target, b.props.power, 7);
    let mut level = Ticked {
        inner: TestLevel::new(b),
        b,
        to: Some(to),
        // A target's own tick writes with `setBlockAndUpdate`.
        flags: flags::UPDATE_ALL,
        handle: true,
        seen: Vec::new(),
        revision: 0,
    };
    let mut ticks = Ticks::new(0);
    ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
    let pos = BlockPos::new(1, 1, 1);
    // The due ticks run as the game runs them, stepped (scheduled_begin,
    // scheduled_step, scheduled_finish), or as tests do, through
    // tick_scheduled; both inside the level tick's `handlingTick`
    // (ServerLevel.java:360-412).
    let run = |level: &mut Ticked, ticks: &mut Ticks, stepped: bool| {
        ticks.begin_handling_tick();
        if stepped {
            assert!(b.scheduled_begin(level, ticks, false));
            while b.scheduled_step(level, ticks, false) {}
            b.scheduled_finish(ticks, false);
        } else {
            b.tick_scheduled(level, ticks);
        }
        ticks.end_handling_tick();
    };
    // One tick of the block at `pos` falls due.
    let due = |level: &mut Ticked, ticks: &mut Ticks, stepped: bool| {
        let (time, block) = (level.inner.time, b.block(level.block_state(pos)));
        ticks.schedule_block(time, pos, block, 1, TickPriority::Normal);
        level.inner.time += 1;
        run(level, ticks, stepped);
    };
    let rod = |facing: &str, powered: &str| {
        let lightning_rod = f.registry.default_state("minecraft:lightning_rod").unwrap();
        let mut s = f.registry.state(lightning_rod).unwrap().clone();
        s.properties.insert("facing".into(), facing.into());
        s.properties.insert("powered".into(), powered.into());
        f.registry.resolve(&s).unwrap()
    };
    for stepped in [false, true] {
        level.seen.clear();
        (level.to, level.handle) = (Some(to), true);
        level.set_raw(pos, powered);
        due(&mut level, &mut ticks, stepped);
        assert_eq!(level.seen, [(pos, powered)]);
        assert_eq!(level.block_state(pos), to);
        // Unhandled, the target's own tick turns it off.
        (level.to, level.handle) = (None, false);
        level.set_raw(pos, powered);
        due(&mut level, &mut ticks, stepped);
        assert_eq!(level.block_state(pos), target);
        // A tick whose block was replaced runs nothing.
        let stone = f.registry.default_state("minecraft:stone").unwrap();
        level.set_raw(pos, powered);
        let block = b.block(powered);
        ticks.schedule_block(level.inner.time, pos, block, 1, TickPriority::Normal);
        level.inner.time += 1;
        level.set_raw(pos, stone);
        run(&mut level, &mut ticks, stepped);
        assert_eq!(level.seen.len(), 2);
        // Changed into another block and unhandled, nothing more runs.
        level.to = Some(stone);
        level.set_raw(pos, powered);
        due(&mut level, &mut ticks, stepped);
        assert_eq!(level.seen.len(), 3);
        assert_eq!(level.block_state(pos), stone);
        // Changed but unhandled, the block ticks as the hook left it: the
        // rod's tick unpowers it facing where the hook turned it.
        (level.to, level.handle) = (Some(rod("north", "true")), false);
        level.set_raw(pos, rod("up", "true"));
        due(&mut level, &mut ticks, stepped);
        assert_eq!(level.block_state(pos), rod("north", "false"));
    }
}

#[test]
#[ignore = "daily"]
fn state_table_matches_registry() {
    let f = fixture();
    let t = &f.behaviours.table;
    assert_eq!(t.state_count(), f.registry.len());
    let stairs = f.registry.default_state("minecraft:oak_stairs").unwrap();
    let key = f.behaviours.props.facing;
    let east = t.with_text(stairs, key, "east").unwrap();
    assert_eq!(f.registry.state(east).unwrap().properties["facing"], "east");
    assert_eq!(t.text(east, f.behaviours.props.half), "bottom");
    assert!(classes::Class::ALL.len() <= 320);
}

#[test]
#[ignore = "daily"]
fn fences_connect_and_disconnect() {
    let mut w = world!();
    let fence = w.id("oak_fence", &[]);
    let a = BlockPos::new(0, 1, 0);
    let c = BlockPos::new(1, 1, 0);
    w.set(a, fence);
    w.set(c, fence);
    assert_eq!(w.prop(a, "east"), "true");
    assert_eq!(w.prop(c, "west"), "true");
    let stone = w.id("stone", &[]);
    w.set(BlockPos::new(0, 1, -1), stone);
    assert_eq!(w.prop(a, "north"), "true", "fences connect to sturdy faces");
    let air = w.b().air();
    w.set(c, air);
    assert_eq!(w.prop(a, "east"), "false");
}

#[test]
#[ignore = "daily"]
fn a_barrel_recounts_its_openers_on_its_scheduled_tick() {
    let mut w = world!();
    let barrel = w.id("barrel", &[("facing", "north"), ("open", "true")]);
    let pos = BlockPos::new(0, 1, 0);
    w.put(pos, barrel);
    let block = w.b().block(barrel);
    // One scheduled tick of the barrel falls due.
    let due = |w: &mut World| {
        w.ticks
            .schedule_block(w.level.time, pos, block, 1, TickPriority::Normal);
        w.tick();
    };
    let sounds = |w: &World, name: &str| {
        w.level
            .events
            .iter()
            .filter(|e| matches!(e, LevelEvent::Sound { sound, .. } if &**sound == name))
            .count()
    };
    let game_events = |w: &World, name: &str| {
        w.level
            .events
            .iter()
            .filter(|e| matches!(e, LevelEvent::GameEvent { event, .. } if *event == name))
            .count()
    };
    // A player walked away while the menu was still counted open.
    w.level.openers.insert(pos, (1, 0));
    due(&mut w);
    assert_eq!(
        w.level.opener_rechecks,
        [pos],
        "BarrelBlock.tick asks its block entity to recheck the openers"
    );
    assert_eq!(
        w.prop(pos, "open"),
        "false",
        "updateBlockState closes the barrel"
    );
    assert_eq!(sounds(&w, "minecraft:block.barrel.close"), 1);
    let pitch = w
        .level
        .events
        .iter()
        .find_map(|e| match e {
            LevelEvent::Sound {
                sound,
                volume,
                pitch,
                ..
            } if &**sound == "minecraft:block.barrel.close" => Some((*volume, *pitch)),
            _ => None,
        })
        .unwrap();
    assert_eq!(pitch.0, 0.5);
    assert!((0.9..1.0).contains(&pitch.1), "pitch {}", pitch.1);
    assert_eq!(game_events(&w, "minecraft:container_close"), 1);
    // A barrel's openerCountChanged is empty: no lid block event (a chest
    // queues one here).
    assert!(
        w.ticks.block_events.is_empty(),
        "a barrel broadcasts no block event"
    );
    // Someone opens it again: the recount finds them and the lid opens.
    w.level.openers.insert(pos, (0, 1));
    due(&mut w);
    assert_eq!(w.prop(pos, "open"), "true");
    assert_eq!(sounds(&w, "minecraft:block.barrel.open"), 1);
    assert_eq!(game_events(&w, "minecraft:container_open"), 1);
    // ContainerOpenersCounter.scheduleRecheck: the recheck repeats while the
    // barrel is open, five ticks later.
    let rechecks = w.level.opener_rechecks.len();
    for _ in 0..5 {
        w.tick();
    }
    assert_eq!(w.level.opener_rechecks.len(), rechecks + 1);
    // Nobody has it open on the next recount: the chain stops there.
    w.level.openers.insert(pos, (1, 0));
    for _ in 0..5 {
        w.tick();
    }
    let rechecks = w.level.opener_rechecks.len();
    for _ in 0..10 {
        w.tick();
    }
    assert_eq!(w.level.opener_rechecks.len(), rechecks);
    assert_eq!(w.prop(pos, "open"), "false");
}

#[test]
#[ignore = "daily"]
fn walls_and_panes_connect() {
    let mut w = world!();
    let wall = w.id("cobblestone_wall", &[]);
    let pane = w.id("glass_pane", &[]);
    w.set(BlockPos::new(0, 1, 0), wall);
    w.set(BlockPos::new(0, 1, 1), wall);
    w.set(BlockPos::new(0, 1, 2), wall);
    assert_eq!(w.prop(BlockPos::new(0, 1, 1), "north"), "low");
    assert_eq!(w.prop(BlockPos::new(0, 1, 1), "south"), "low");
    assert_eq!(
        w.prop(BlockPos::new(0, 1, 1), "up"),
        "false",
        "straight wall drops its post"
    );
    let stone = w.id("stone", &[]);
    w.set(BlockPos::new(0, 2, 1), stone);
    assert_eq!(w.prop(BlockPos::new(0, 1, 1), "north"), "tall");
    // `#wall_side_shape_override`: a honey block above covers by its full
    // outline cube, not its inset collision column, so the sides stay tall.
    w.set(BlockPos::new(0, 2, 1), w.id("honey_block", &[]));
    assert_eq!(w.prop(BlockPos::new(0, 1, 1), "north"), "tall");
    assert_eq!(w.prop(BlockPos::new(0, 1, 1), "south"), "tall");
    w.set(BlockPos::new(5, 1, 0), pane);
    w.set(BlockPos::new(6, 1, 0), pane);
    assert_eq!(w.prop(BlockPos::new(5, 1, 0), "east"), "true");
}

#[test]
#[ignore = "daily"]
fn stairs_form_corners() {
    let mut w = world!();
    let north = w.id("oak_stairs", &[("facing", "north")]);
    let east = w.id("oak_stairs", &[("facing", "east")]);
    w.set(BlockPos::new(0, 1, 0), north);
    w.set(BlockPos::new(0, 1, -1), east);
    // The north-facing stair has an east-facing stair behind it.
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "shape"), "outer_right");
}

#[test]
#[ignore = "daily"]
fn torch_and_door_halves_break_with_support() {
    let mut w = world!();
    w.floor(0, 3, "stone");
    let torch = w.id("torch", &[]);
    w.set(BlockPos::new(1, 1, 1), torch);
    let door = w.id("oak_door", &[("half", "lower")]);
    let upper = w.id("oak_door", &[("half", "upper")]);
    w.set(BlockPos::new(0, 1, 0), door);
    w.set(BlockPos::new(0, 2, 0), upper);
    let air = w.b().air();
    w.set(BlockPos::new(1, 0, 1), air);
    assert_eq!(
        w.get(BlockPos::new(1, 1, 1)),
        air,
        "torch pops without support"
    );
    assert!(
        w.level
            .events
            .iter()
            .any(|e| matches!(e, LevelEvent::DropResources { .. }))
    );
    w.set(BlockPos::new(0, 1, 0), air);
    assert_eq!(
        w.get(BlockPos::new(0, 2, 0)),
        air,
        "upper door half goes with the lower"
    );
}

#[test]
#[ignore = "daily"]
fn snowy_grass_and_chests_pair() {
    let mut w = world!();
    let grass = w.id("grass_block", &[]);
    w.set(BlockPos::new(0, 0, 0), grass);
    let snow = w.id("snow", &[]);
    w.set(BlockPos::new(0, 1, 0), snow);
    assert_eq!(w.prop(BlockPos::new(0, 0, 0), "snowy"), "true");
    // A left chest's partner sits clockwise of its facing; removing the
    // partner makes it single again.
    let left = w.id("chest", &[("facing", "north"), ("type", "left")]);
    let right = w.id("chest", &[("facing", "north"), ("type", "right")]);
    w.set(BlockPos::new(3, 1, 0), left);
    w.set(BlockPos::new(4, 1, 0), right);
    let air = w.b().air();
    w.set(BlockPos::new(4, 1, 0), air);
    assert_eq!(w.prop(BlockPos::new(3, 1, 0), "type"), "single");
}

/// `FallingBlock.tick` runs the block's own `falling` hook: `AnvilBlock.falling`
/// is `setHurtsEntities(2.0F, 40)`, so a falling anvil carries the distance
/// damage and a falling sand block does not. Vanilla asks the class, not the
/// name.
#[test]
#[ignore = "daily"]
fn a_falling_anvil_carries_its_distance_damage_and_sand_does_not() {
    let mut w = world!();
    let anvil = w.id("anvil", &[("facing", "north")]);
    let sand = w.id("sand", &[]);
    // `set` is the path the game takes: it runs the neighbour update that
    // schedules `FallingBlock.tick` (`Class::FallingBlock`, two ticks later).
    // `put` only writes the state, and nothing ever falls.
    w.set(BlockPos::new(0, 5, 0), anvil);
    w.set(BlockPos::new(2, 5, 0), sand);
    let hurt = |w: &World, state| {
        w.level.events.iter().find_map(|e| match e {
            LevelEvent::FallingBlock {
                state: s,
                hurt_per_distance,
                ..
            } if *s == state => Some(*hurt_per_distance),
            _ => None,
        })
    };
    for _ in 0..4 {
        if hurt(&w, anvil).is_some() && hurt(&w, sand).is_some() {
            break;
        }
        w.tick();
    }
    assert_eq!(hurt(&w, anvil), Some(Some(2.0)));
    assert_eq!(hurt(&w, sand), Some(None));
}

#[test]
#[ignore = "daily"]
fn sand_falls_and_concrete_solidifies() {
    let mut w = world!();
    let sand = w.id("sand", &[]);
    w.set(BlockPos::new(0, 5, 0), sand);
    w.tick();
    w.tick();
    assert_eq!(w.get(BlockPos::new(0, 5, 0)), w.b().air());
    assert!(
        w.level
            .events
            .iter()
            .any(|e| matches!(e, LevelEvent::FallingBlock { state, .. } if *state == sand))
    );
    w.floor(0, 2, "stone");
    let water = w.id("water", &[]);
    w.put(BlockPos::new(1, 1, 0), water);
    let powder = w.id("white_concrete_powder", &[]);
    let landing = w.b().falling_block_landed(
        &mut w.level,
        &mut w.ticks,
        BlockPos::new(0, 1, 0),
        powder,
        false,
        false,
    );
    assert_eq!(
        landing,
        falling::Landing::Placed(w.id("white_concrete", &[]))
    );
}

#[test]
#[ignore = "daily"]
fn water_keeps_spreading_over_waterlogged_scaffolding() {
    // `FlowingFluid.canPassThroughWall` reads `getCollisionShape(level, pos)`,
    // where scaffolding is the stable shape: a full top face, so the water above
    // it is no water hole and still spreads sideways.
    let mut w = world!();
    w.floor(0, 10, "stone");
    let stone = w.id("stone", &[]);
    for x in 0..=9 {
        w.put(BlockPos::new(x, 1, -1), stone);
        w.put(BlockPos::new(x, 1, 1), stone);
    }
    let scaffolding = w.id(
        "scaffolding",
        &[
            ("bottom", "false"),
            ("distance", "0"),
            ("waterlogged", "true"),
        ],
    );
    // Stone under it keeps it supported, so its own tick leaves it in place.
    w.put(BlockPos::new(5, -1, 0), stone);
    w.put(BlockPos::new(5, 0, 0), scaffolding);
    let water = w.id("water", &[]);
    w.set(BlockPos::new(0, 1, 0), water);
    for _ in 0..80 {
        w.tick();
    }
    for d in 1..=7 {
        let pos = BlockPos::new(d, 1, 0);
        assert_eq!(w.prop(pos, "level"), d.to_string(), "flow at {d}");
    }
}

#[test]
#[ignore = "daily"]
fn refused_spread_keeps_water_out_of_a_guarded_block() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    w.level.guarded.insert(BlockPos::new(3, 1, 0));
    let water = w.id("water", &[]);
    w.set(BlockPos::new(0, 1, 0), water);
    for _ in 0..60 {
        w.tick();
    }
    assert_eq!(w.prop(BlockPos::new(2, 1, 0), "level"), "2");
    assert_eq!(w.get(BlockPos::new(3, 1, 0)), w.b().air());
    // Water still reaches (4, 1, 0) around the guarded block.
    assert_eq!(w.prop(BlockPos::new(4, 1, 0), "level"), "6");
}

#[test]
#[ignore = "daily"]
fn bucket_source_removal_drains_spread_water() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    let at = BlockPos::new(0, 1, 0);
    assert!(
        w.b()
            .bucket_empty(
                &mut w.level,
                &mut w.ticks,
                at,
                None,
                BucketContent::Fluid(crate::fluid::FluidKind::Water),
                "minecraft:item.bucket.empty",
                false,
                false
            )
            .is_some()
    );
    for _ in 0..60 {
        w.tick();
    }
    assert_ne!(w.get(BlockPos::new(1, 1, 0)), w.b().air());
    assert_eq!(
        w.b().bucket_pickup(&mut w.level, &mut w.ticks, at, false),
        Some("minecraft:water_bucket")
    );
    for _ in 0..120 {
        w.tick();
    }
    for x in -8..=8 {
        for z in -8..=8 {
            assert_eq!(
                w.get(BlockPos::new(x, 1, z)),
                w.b().air(),
                "water remains at {x}, {z}"
            );
        }
    }
}

#[test]
#[ignore = "daily"]
fn water_falls_and_makes_sources() {
    let mut w = world!();
    w.floor(0, 4, "stone");
    let water = w.id("water", &[]);
    w.set(BlockPos::new(0, 4, 0), water);
    for _ in 0..30 {
        w.tick();
    }
    assert_eq!(
        w.prop(BlockPos::new(0, 3, 0), "level"),
        "8",
        "falling water"
    );
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "level"), "8");
    // Two sources make a third (no holes within slope distance, so the
    // sources spread in every direction).
    let mut w = world!();
    w.floor(0, 12, "stone");
    w.set(BlockPos::new(0, 1, 0), water);
    w.set(BlockPos::new(2, 1, 0), water);
    for _ in 0..20 {
        w.tick();
    }
    assert_eq!(w.get(BlockPos::new(1, 1, 0)), water);
    // On a small platform the water instead seeks the nearest edges.
    let mut w = world!();
    w.floor(0, 4, "stone");
    w.set(BlockPos::new(0, 1, 0), water);
    w.set(BlockPos::new(2, 1, 0), water);
    for _ in 0..20 {
        w.tick();
    }
    assert_eq!(w.get(BlockPos::new(1, 1, 0)), w.b().air());
    assert_eq!(w.prop(BlockPos::new(-1, 1, 0), "level"), "1");
}

#[test]
#[ignore = "daily"]
fn lava_meets_water() {
    let mut w = world!();
    w.floor(0, 4, "stone");
    let lava = w.id("lava", &[]);
    let water = w.id("water", &[]);
    w.set(BlockPos::new(0, 1, 0), lava);
    w.set(BlockPos::new(1, 1, 0), water);
    assert_eq!(w.get(BlockPos::new(0, 1, 0)), w.id("obsidian", &[]));
    let mut w = world!();
    w.floor(0, 4, "stone");
    w.set(BlockPos::new(0, 1, 0), lava);
    for _ in 0..40 {
        w.tick();
    }
    w.set(BlockPos::new(1, 2, 0), water);
    for _ in 0..40 {
        w.tick();
    }
    assert_eq!(
        w.get(BlockPos::new(1, 1, 0)),
        w.id("cobblestone", &[]),
        "{}",
        w.name(BlockPos::new(1, 1, 0))
    );
}

#[test]
#[ignore = "daily"]
fn waterlogged_blocks_schedule_water() {
    let mut w = world!();
    w.floor(0, 4, "stone");
    let slab = w.id("oak_slab", &[("waterlogged", "true")]);
    w.set(BlockPos::new(0, 1, 0), slab);
    // A neighbour shape update schedules the slab's water tick.
    let stone = w.id("stone", &[]);
    w.set(BlockPos::new(0, 1, 1), stone);
    for _ in 0..20 {
        w.tick();
    }
    assert_eq!(w.prop(BlockPos::new(1, 1, 0), "level"), "1");
}

#[test]
#[ignore = "daily"]
fn redstone_lever_wire_and_lamp() {
    let mut w = world!();
    w.floor(0, 20, "stone");
    let wire = w.id("redstone_wire", &[]);
    let lamp = w.id("redstone_lamp", &[]);
    let lever = w.id("lever", &[("face", "floor"), ("facing", "north")]);
    for x in 1..=5 {
        w.set(BlockPos::new(x, 1, 0), wire);
    }
    w.set(BlockPos::new(6, 1, 0), lamp);
    w.set(BlockPos::new(0, 1, 0), lever);
    let lever_on = w
        .b()
        .table
        .set_bool(w.get(BlockPos::new(0, 1, 0)), w.b().props.powered, true);
    w.set(BlockPos::new(0, 1, 0), lever_on);
    assert_eq!(w.prop(BlockPos::new(1, 1, 0), "power"), "15");
    assert_eq!(w.prop(BlockPos::new(5, 1, 0), "power"), "11");
    assert_eq!(w.prop(BlockPos::new(6, 1, 0), "lit"), "true");
    let lever_off = w.b().table.set_bool(lever_on, w.b().props.powered, false);
    w.set(BlockPos::new(0, 1, 0), lever_off);
    assert_eq!(w.prop(BlockPos::new(3, 1, 0), "power"), "0");
    for _ in 0..5 {
        w.tick();
    }
    assert_eq!(w.prop(BlockPos::new(6, 1, 0), "lit"), "false");
}

#[test]
#[ignore = "daily"]
fn weak_power_hook_controls_indirect_signal_at_its_block() {
    let mut w = world!();
    let glass = w.id("glass", &[]);
    let stone = w.id("stone", &[]);
    let pos = BlockPos::new(4, 1, 0);
    let source = BlockPos::new(5, 1, 0);
    w.put(pos, glass);
    w.level.signals.insert(source, (0, 15, None));
    let signal = |w: &mut World<'_>| {
        w.f.behaviours
            .sim(&mut w.level, &mut w.ticks)
            .signal(pos, Direction::East)
    };
    assert_eq!(signal(&mut w), 0);
    w.level.weak_power.insert(pos, true);
    assert_eq!(signal(&mut w), 15);
    assert_eq!(
        *w.level.weak_power_directions.borrow(),
        vec![Direction::East]
    );
    w.put(pos, stone);
    w.level.weak_power.insert(pos, false);
    assert_eq!(signal(&mut w), 0);
    w.level.weak_power.clear();
    assert_eq!(signal(&mut w), 15);
}

#[test]
#[ignore = "daily"]
fn wire_connects_only_to_the_block_that_answers_should_redstone_wire_connect_to() {
    let mut w = world!();
    w.floor(0, 20, "stone");
    let wire = w.id("redstone_wire", &[]);
    let glass = w.id("glass", &[]);
    w.set(BlockPos::new(4, 1, 0), glass);
    w.set(BlockPos::new(5, 1, 0), wire);
    w.set(BlockPos::new(6, 1, 0), glass);
    let pos = BlockPos::new(5, 1, 0);
    let connection = |w: &mut World<'_>| {
        w.f.behaviours
            .sim(&mut w.level, &mut w.ticks)
            .wire_connection_state(wire, pos)
    };
    let before = connection(&mut w);
    assert_eq!(
        w.f.registry.state(before).unwrap().properties["east"],
        "none"
    );
    w.level.wire_connect.insert(BlockPos::new(6, 1, 0), true);
    let connected = connection(&mut w);
    assert_eq!(
        w.f.registry.state(connected).unwrap().properties["east"],
        "side"
    );
    w.level.wire_connect.remove(&BlockPos::new(6, 1, 0));
    assert_eq!(connection(&mut w), before);
}

#[test]
#[ignore = "daily"]
fn connections_follow_connects_to_both_ways() {
    // Each kind with its block and the side values for connected and not.
    for (kind, block, yes, no) in [
        (ConnectionKind::Fence, "oak_fence", "true", "false"),
        (ConnectionKind::Wall, "cobblestone_wall", "low", "none"),
        (ConnectionKind::Bars, "glass_pane", "true", "false"),
    ] {
        let mut w = world!();
        let own = w.id(block, &[]);
        let stone = w.id("stone", &[]);
        let glass = w.id("glass", &[]);
        let dirt = w.id("dirt", &[]);
        let pos = BlockPos::new(0, 1, 0);
        // The neighbour is east of the block. Fences and walls take vanilla's
        // direction, from the neighbour toward the block; bars take none, so
        // theirs is the hook's.
        let connects = |w: &mut World<'_>, neighbour, sturdy| {
            let sim = w.f.behaviours.sim(&mut w.level, &mut w.ticks);
            match kind {
                ConnectionKind::Fence => {
                    sim.fence_connects_to(pos, own, neighbour, sturdy, Direction::West)
                }
                ConnectionKind::Wall => {
                    sim.wall_connects_to(pos, own, neighbour, sturdy, Direction::West)
                }
                ConnectionKind::Bars => {
                    sim.bars_attach_to(pos, own, neighbour, sturdy, Direction::East)
                }
                _ => unreachable!("every connection kind is matched"),
            }
        };
        // Vanilla: a sturdy face connects, a glass block's face does not.
        assert!(connects(&mut w, stone, true), "{block}");
        assert!(!connects(&mut w, glass, false), "{block}");
        assert!(w.level.connection_asks.borrow().is_empty(), "{block}");
        // The hook denies what vanilla connects, and connects what it doesn't.
        w.level.connect.insert((kind, stone), false);
        w.level.connect.insert((kind, glass), true);
        assert!(!connects(&mut w, stone, true), "{block}");
        assert!(connects(&mut w, glass, false), "{block}");
        // The hook is told its kind and the way from the block to the neighbour.
        assert_eq!(
            *w.level.connection_asks.borrow().last().unwrap(),
            (kind, Direction::East)
        );
        // A state the hook doesn't answer keeps vanilla's answer.
        assert!(connects(&mut w, dirt, true), "{block}");
        // Placed and updated blocks take the hook's answer: glass east of the
        // block connects, stone west of it doesn't.
        w.floor(0, 2, "stone");
        w.set(BlockPos::new(1, 1, 0), glass);
        w.set(BlockPos::new(-1, 1, 0), stone);
        w.place(block, BlockPos::new(0, 0, 0), Direction::Up, 0.0, 90.0, 0.0);
        assert_eq!(w.prop(pos, "east"), yes, "{block}");
        assert_eq!(w.prop(pos, "west"), no, "{block}");
        w.set(BlockPos::new(0, 1, 1), dirt);
        assert_eq!(w.prop(pos, "south"), yes, "{block}");
        assert_eq!(
            *w.level.connection_asks.borrow().last().unwrap(),
            (kind, Direction::South)
        );
    }
}

#[test]
#[ignore = "daily"]
fn repeater_delays_and_torch_inverts() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    let block = w.id("redstone_block", &[]);
    // A repeater takes its input from the side it faces.
    let repeater = w.id("repeater", &[("facing", "west")]);
    w.set(BlockPos::new(1, 1, 0), repeater);
    w.set(BlockPos::new(0, 1, 0), block);
    assert_eq!(w.prop(BlockPos::new(1, 1, 0), "powered"), "false");
    w.tick();
    w.tick();
    assert_eq!(w.prop(BlockPos::new(1, 1, 0), "powered"), "true");
    let torch = w.id("redstone_torch", &[]);
    let stone = w.id("stone", &[]);
    w.set(BlockPos::new(5, 1, 0), stone);
    w.set(BlockPos::new(5, 2, 0), torch);
    // A redstone block only weakly powers the stone: the torch stays lit.
    w.set(BlockPos::new(6, 1, 0), block);
    w.tick();
    w.tick();
    assert_eq!(w.prop(BlockPos::new(5, 2, 0), "lit"), "true");
    // A lever on the stone strongly powers it.
    let air = w.b().air();
    w.set(BlockPos::new(6, 1, 0), air);
    let lever = w.id(
        "lever",
        &[("face", "wall"), ("facing", "east"), ("powered", "true")],
    );
    w.set(BlockPos::new(6, 1, 0), lever);
    // LeverBlock.pull notifies the attached block's neighbours.
    let lever_block = w.b().block(lever);
    w.b().update_neighbors_at(
        &mut w.level,
        &mut w.ticks,
        BlockPos::new(5, 1, 0),
        lever_block,
    );
    w.tick();
    w.tick();
    assert_eq!(w.prop(BlockPos::new(5, 2, 0), "lit"), "false");
}

/// A fence gate plays its wood's open and close sound at all three sites
/// that read it (`FenceGateBlock.useWithoutItem`, `neighborChanged` and
/// `onExplosionHit`), once each.
#[test]
#[ignore = "daily"]
fn a_fence_gate_plays_the_open_and_close_sound_of_its_data() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    let gate = w.id("oak_fence_gate", &[("facing", "north")]);
    let sounds = |w: &World| {
        w.level
            .events
            .iter()
            .filter_map(|e| match e {
                LevelEvent::Sound { sound, .. } => Some(sound.to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let open = "minecraft:block.fence_gate.open";
    let close = "minecraft:block.fence_gate.close";

    let used = BlockPos::new(0, 1, 0);
    w.put(used, gate);
    w.use_block(used);
    assert_eq!(sounds(&w), [open]);
    w.level.events.clear();
    w.use_block(used);
    assert_eq!(sounds(&w), [close]);

    w.level.events.clear();
    let wired = BlockPos::new(4, 1, 0);
    w.set(wired, gate);
    w.set(BlockPos::new(5, 1, 0), w.id("redstone_block", &[]));
    assert_eq!(w.prop(wired, "open"), "true");
    assert_eq!(sounds(&w), [open], "neighborChanged opens the powered gate");
    w.level.events.clear();
    w.set(BlockPos::new(5, 1, 0), w.b().air());
    assert_eq!(w.prop(wired, "open"), "false");
    assert_eq!(sounds(&w), [close]);

    w.level.events.clear();
    let blasted = BlockPos::new(8, 1, 0);
    w.put(blasted, gate);
    assert!(
        w.f.behaviours
            .fence_gate_exploded(&mut w.level, &mut w.ticks, blasted)
    );
    assert_eq!(
        sounds(&w),
        [open],
        "onExplosionHit toggles an unpowered gate"
    );
    w.level.events.clear();
    assert!(
        w.f.behaviours
            .fence_gate_exploded(&mut w.level, &mut w.ticks, blasted)
    );
    assert_eq!(sounds(&w), [close]);
}

#[test]
#[ignore = "daily"]
fn crops_grow_and_leaves_decay() {
    let mut w = world!();
    let farmland = w.id("farmland", &[("moisture", "7")]);
    let wheat = w.id("wheat", &[]);
    w.put(BlockPos::new(0, 0, 0), farmland);
    w.put(BlockPos::new(0, 1, 0), wheat);
    for _ in 0..400 {
        w.b()
            .random_tick(&mut w.level, &mut w.ticks, BlockPos::new(0, 1, 0));
    }
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "age"), "7");
    let leaves = w.id("oak_leaves", &[("distance", "7")]);
    w.put(BlockPos::new(5, 5, 5), leaves);
    w.b()
        .random_tick(&mut w.level, &mut w.ticks, BlockPos::new(5, 5, 5));
    assert_eq!(w.get(BlockPos::new(5, 5, 5)), w.b().air());
    let log = w.id("oak_log", &[]);
    let leaf = w.id("oak_leaves", &[]);
    w.set(BlockPos::new(9, 5, 5), leaf);
    w.set(BlockPos::new(8, 5, 5), log);
    w.tick();
    assert_eq!(w.prop(BlockPos::new(9, 5, 5), "distance"), "1");

    // During generation a waterlogged leaf must request both updates, in order.
    use ticks::{CapturedTick, CapturedTickKind};
    let pos = BlockPos::new(9, 5, 5);
    let wet = w.id("oak_leaves", &[("distance", "7"), ("waterlogged", "true")]);
    w.put(pos, wet);
    w.ticks.capture = Some(Vec::new());
    w.b().update_shape(
        &mut w.level,
        &mut w.ticks,
        wet,
        pos,
        Direction::West,
        pos.offset(-1, 0, 0),
        log,
    );
    let captured = w.ticks.capture.take().unwrap();
    let [water, leaves] = captured.as_slice() else {
        panic!("expected water and leaf ticks, got {captured:?}");
    };
    assert!(matches!(
        water,
        CapturedTick {
            kind: CapturedTickKind::Fluid(crate::fluid::FluidKind::Water),
            delay: 5,
            ..
        }
    ));
    assert!(matches!(leaves.kind, CapturedTickKind::Block(id) if id == w.b().block(leaf)));
    assert_eq!((water.pos, leaves.pos, leaves.delay), (pos, pos, 1));
}

impl World<'_> {
    /// Right-click `item` on the `face` of `clicked`, hitting the face centre
    /// (offset vertically by `dy`), looking with `yaw`/`pitch`.
    fn place(
        &mut self,
        item: &str,
        clicked: BlockPos,
        face: Direction,
        yaw: f32,
        pitch: f32,
        dy: f64,
    ) -> PlaceOutcome {
        let [nx, ny, nz] = face.normal();
        let hit = horizon_core::geometry::Vec3::new(
            f64::from(clicked.x) + 0.5 + f64::from(nx) * 0.5,
            f64::from(clicked.y) + 0.5 + f64::from(ny) * 0.5 + dy,
            f64::from(clicked.z) + 0.5 + f64::from(nz) * 0.5,
        );
        let ctx = PlaceContext {
            clicked_pos: clicked,
            face,
            hit,
            inside: false,
            source: PlacementSource::Player {
                yaw,
                pitch,
                sneaking: false,
            },
            item: format!("minecraft:{item}"),
            can_use_game_master_blocks: false,
        };
        self.f
            .behaviours
            .place_block(&mut self.level, &mut self.ticks, &ctx)
    }
    fn use_block(&mut self, pos: BlockPos) -> InteractionResult {
        let player = PlayerContext {
            yaw: 0.0,
            pitch: 0.0,
            may_build: true,
            can_eat: true,
            game_master: false,
            respawn_point: None,
        };
        let hit = horizon_core::geometry::Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z),
        );
        let state = self.level.block_state(pos);
        self.f.behaviours.use_without_item(
            &mut self.level,
            &mut self.ticks,
            state,
            horizon_core::geometry::BlockHit {
                block: pos,
                direction: Direction::North,
                location: hit,
                inside: false,
            },
            player,
        )
    }
    /// Right-click the north face of `pos` with `item` (or an empty hand),
    /// and which of `useItemOn` and `useWithoutItem` answered.
    fn use_branch(&mut self, pos: BlockPos, item: Option<&str>) -> (InteractionResult, UseBranch) {
        let player = PlayerContext {
            yaw: 0.0,
            pitch: 0.0,
            may_build: true,
            can_eat: false,
            game_master: false,
            respawn_point: None,
        };
        let hit = horizon_core::geometry::Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z),
        );
        let state = self.level.block_state(pos);
        self.f.behaviours.use_item_on_branch(
            &mut self.level,
            &mut self.ticks,
            state,
            horizon_core::geometry::BlockHit {
                block: pos,
                direction: Direction::North,
                location: hit,
                inside: false,
            },
            player,
            item,
        )
    }
    /// Right-click the north face of `pos` holding `item` in the main hand.
    fn use_item(&mut self, pos: BlockPos, item: &str) -> InteractionResult {
        self.use_item_on(pos, Some(item), 0.5)
    }
    /// Right-click the north face of `pos` with an empty main hand.
    fn use_empty_hand(&mut self, pos: BlockPos) -> InteractionResult {
        self.use_item_on(pos, None, 0.5)
    }
    /// Right-click the north face of `pos` with an empty main hand, hitting
    /// `dy` blocks above the block's floor.
    fn use_empty_hand_at(&mut self, pos: BlockPos, dy: f64) -> InteractionResult {
        self.use_item_on(pos, None, dy)
    }
    fn use_item_on(&mut self, pos: BlockPos, item: Option<&str>, dy: f64) -> InteractionResult {
        let player = PlayerContext {
            yaw: 0.0,
            pitch: 0.0,
            may_build: true,
            can_eat: true,
            game_master: false,
            respawn_point: None,
        };
        let hit = horizon_core::geometry::Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + dy,
            f64::from(pos.z),
        );
        self.f.behaviours.use_item_on(
            &mut self.level,
            &mut self.ticks,
            horizon_core::geometry::BlockHit {
                block: pos,
                direction: Direction::North,
                location: hit,
                inside: false,
            },
            player,
            item,
        )
    }
}

#[test]
#[ignore = "daily"]
fn use_on_a_block_says_which_branch_answered() {
    // ServerPlayerGameMode.useItemOn: ITEM_USED_ON_BLOCK when useItemOn
    // consumes the click, DEFAULT_BLOCK_USE when useWithoutItem does.
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    // A lever has no useItemOn of its own: it flips with any hand.
    let lever = w.id("lever", &[("face", "floor"), ("facing", "north")]);
    for item in [None, Some("minecraft:stick")] {
        w.put(pos, lever);
        let (result, branch) = w.use_branch(pos, item);
        assert!(result.consumes_action(), "{item:?}");
        assert_eq!(branch, UseBranch::WithoutItem, "{item:?}");
    }
    // RespawnAnchorBlock.useItemOn: glowstone charges it.
    let anchor = w.id("respawn_anchor", &[("charges", "0")]);
    w.put(pos, anchor);
    assert_eq!(
        w.use_branch(pos, Some("minecraft:glowstone")),
        (InteractionResult::Success, UseBranch::ItemOn)
    );
    // CandleBlock.useItemOn: an empty hand snuffs a lit candle.
    let candle = w.id("candle", &[("candles", "1"), ("lit", "true")]);
    w.put(pos, candle);
    assert_eq!(
        w.use_branch(pos, None),
        (InteractionResult::Success, UseBranch::ItemOn)
    );
    // SweetBerryBushBlock.useItemOn: bone meal on a growing bush passes on
    // to the item without trying the empty hand.
    let bush = w.id("sweet_berry_bush", &[("age", "0")]);
    w.put(pos, bush);
    assert_eq!(
        w.use_branch(pos, Some("minecraft:bone_meal")),
        (InteractionResult::Pass, UseBranch::ItemOn)
    );
}

#[test]
#[ignore = "daily"]
fn mining_lights_redstone_ore_until_its_random_tick() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    for ore in ["redstone_ore", "deepslate_redstone_ore"] {
        let unlit = w.id(ore, &[("lit", "false")]);
        let lit = w.id(ore, &[("lit", "true")]);
        w.put(pos, unlit);
        w.b().attack_block(&mut w.level, &mut w.ticks, pos);
        assert_eq!(w.get(pos), lit);
        w.b().attack_block(&mut w.level, &mut w.ticks, pos);
        assert_eq!(w.get(pos), lit);
        w.b().random_tick(&mut w.level, &mut w.ticks, pos);
        assert_eq!(w.get(pos), unlit);
    }
    let stone = w.id("stone", &[]);
    w.put(pos, stone);
    w.b().attack_block(&mut w.level, &mut w.ticks, pos);
    assert_eq!(w.get(pos), stone);
}

#[test]
#[ignore = "daily"]
fn placement_orients_blocks() {
    let mut w = world!();
    w.floor(0, 6, "stone");
    let ground = BlockPos::new(0, 0, 0);
    // Looking north (yaw 180) at the top of the floor.
    w.place("oak_stairs", ground, Direction::Up, 180.0, 30.0, 0.0);
    assert_eq!(
        w.name(BlockPos::new(0, 1, 0)),
        "oak_stairs[facing=north,half=bottom,shape=straight,waterlogged=false]"
    );
    w.place(
        "oak_log",
        BlockPos::new(1, 0, 0),
        Direction::Up,
        0.0,
        0.0,
        0.0,
    );
    w.place(
        "oak_log",
        BlockPos::new(1, 1, 0),
        Direction::East,
        0.0,
        0.0,
        0.0,
    );
    assert_eq!(w.prop(BlockPos::new(2, 1, 0), "axis"), "x");
    // Torch against the log's east face becomes a wall torch facing east.
    w.place(
        "torch",
        BlockPos::new(2, 1, 0),
        Direction::East,
        270.0,
        0.0,
        0.0,
    );
    assert_eq!(w.name(BlockPos::new(3, 1, 0)), "wall_torch[facing=east]");
    // Furnaces face the player; observers face where the player looks.
    w.place(
        "furnace",
        BlockPos::new(-2, 0, 0),
        Direction::Up,
        0.0,
        0.0,
        0.0,
    );
    assert_eq!(w.prop(BlockPos::new(-2, 1, 0), "facing"), "north");
    w.place(
        "observer",
        BlockPos::new(-3, 0, 0),
        Direction::Up,
        0.0,
        0.0,
        0.0,
    );
    assert_eq!(w.prop(BlockPos::new(-3, 1, 0), "facing"), "south");
}

#[test]
#[ignore = "daily"]
fn placement_merges_slabs_and_stacks() {
    let mut w = world!();
    w.floor(0, 4, "stone");
    let ground = BlockPos::new(0, 0, 0);
    w.place("oak_slab", ground, Direction::Up, 0.0, 60.0, 0.0);
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "type"), "bottom");
    w.place(
        "oak_slab",
        BlockPos::new(0, 1, 0),
        Direction::Up,
        0.0,
        60.0,
        -0.5,
    );
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "type"), "double");
    // Clicking the upper half of a side face places a top slab.
    w.place(
        "oak_slab",
        BlockPos::new(0, 1, 0),
        Direction::East,
        0.0,
        0.0,
        0.25,
    );
    assert_eq!(w.prop(BlockPos::new(1, 1, 0), "type"), "top");
    w.place(
        "snow",
        BlockPos::new(3, 0, 0),
        Direction::Up,
        0.0,
        60.0,
        0.0,
    );
    w.place(
        "snow",
        BlockPos::new(3, 1, 0),
        Direction::Up,
        0.0,
        60.0,
        -0.375,
    );
    assert_eq!(w.prop(BlockPos::new(3, 1, 0), "layers"), "2");
    w.place(
        "candle",
        BlockPos::new(-3, 0, 0),
        Direction::Up,
        0.0,
        60.0,
        0.0,
    );
    w.place(
        "candle",
        BlockPos::new(-3, 1, 0),
        Direction::Up,
        0.0,
        60.0,
        -0.4,
    );
    assert_eq!(w.prop(BlockPos::new(-3, 1, 0), "candles"), "2");
}

#[test]
#[ignore = "daily"]
fn doors_beds_and_plants_place_both_halves() {
    let mut w = world!();
    w.floor(0, 6, "grass_block");
    let ground = BlockPos::new(0, 0, 0);
    w.place("oak_door", ground, Direction::Up, 180.0, 30.0, 0.0);
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "half"), "lower");
    assert_eq!(w.prop(BlockPos::new(0, 2, 0), "half"), "upper");
    assert_eq!(
        w.use_block(BlockPos::new(0, 1, 0)),
        InteractionResult::Success
    );
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "open"), "true");
    assert_eq!(
        w.prop(BlockPos::new(0, 2, 0), "open"),
        "true",
        "the upper half follows"
    );
    w.place(
        "red_bed",
        BlockPos::new(3, 0, 0),
        Direction::Up,
        180.0,
        30.0,
        0.0,
    );
    assert_eq!(w.prop(BlockPos::new(3, 1, 0), "part"), "foot");
    assert_eq!(w.prop(BlockPos::new(3, 1, -1), "part"), "head");
    w.place(
        "sunflower",
        BlockPos::new(-3, 0, 0),
        Direction::Up,
        0.0,
        30.0,
        0.0,
    );
    assert_eq!(w.prop(BlockPos::new(-3, 2, 0), "half"), "upper");
    // Iron doors cannot be opened by hand.
    w.place(
        "iron_door",
        BlockPos::new(5, 0, 0),
        Direction::Up,
        180.0,
        30.0,
        0.0,
    );
    assert_eq!(w.use_block(BlockPos::new(5, 1, 0)), InteractionResult::Pass);
    // A placement into a solid block fails.
    assert_eq!(
        w.place(
            "stone",
            BlockPos::new(0, 0, 0),
            Direction::West,
            0.0,
            0.0,
            0.0
        ),
        PlaceOutcome::Failed
    );
}

#[test]
#[ignore = "daily"]
fn levers_power_wire_through_interaction() {
    let mut w = world!();
    w.floor(0, 8, "stone");
    w.place(
        "lever",
        BlockPos::new(0, 0, 0),
        Direction::Up,
        0.0,
        60.0,
        0.0,
    );
    for x in 1..=3 {
        w.place(
            "redstone",
            BlockPos::new(x, 0, 0),
            Direction::Up,
            0.0,
            60.0,
            0.0,
        );
    }
    assert_eq!(
        w.use_block(BlockPos::new(0, 1, 0)),
        InteractionResult::Success
    );
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "powered"), "true");
    assert_eq!(w.prop(BlockPos::new(3, 1, 0), "power"), "13");
    w.use_block(BlockPos::new(0, 1, 0));
    assert_eq!(w.prop(BlockPos::new(1, 1, 0), "power"), "0");
    // Buttons release after their pressed time.
    w.place(
        "stone_button",
        BlockPos::new(5, 0, 0),
        Direction::Up,
        0.0,
        60.0,
        0.0,
    );
    w.use_block(BlockPos::new(5, 1, 0));
    assert_eq!(w.prop(BlockPos::new(5, 1, 0), "powered"), "true");
    for _ in 0..20 {
        w.tick();
    }
    assert_eq!(w.prop(BlockPos::new(5, 1, 0), "powered"), "false");
}

/// The game events a player's lever flip and block break posted, by event and
/// position, with whether vanilla gives them no source entity.
fn game_event_sources(w: &World) -> Vec<(&'static str, BlockPos, bool)> {
    w.level
        .events
        .iter()
        .filter_map(|e| match *e {
            LevelEvent::GameEvent {
                pos,
                event,
                sourceless,
                ..
            } => Some((event, pos, sourceless)),
            _ => None,
        })
        .collect()
}

#[test]
#[ignore = "daily"]
fn neighbour_updates_post_game_events_without_a_source() {
    // #20789: the note block its wire powers plays `playNote(null, …)` from
    // `NoteBlock.neighborChanged`, a torch that loses its support goes through
    // `Level.destroyBlock(pos, true, null)`, and the clicked lever itself calls
    // `pull(state, level, pos, null)` (`LeverBlock.useWithoutItem` and
    // `onExplosionHit`, read from the 26.3 and 26.4.1 jars' bytecode), so the
    // player is null in all of their game events.
    let mut w = world!();
    w.floor(0, 8, "stone");
    let note = BlockPos::new(3, 1, 0);
    let harp = w.id(
        "note_block",
        &[("instrument", "harp"), ("note", "0"), ("powered", "false")],
    );
    w.put(note, harp);
    w.place(
        "lever",
        BlockPos::new(0, 0, 0),
        Direction::Up,
        0.0,
        60.0,
        0.0,
    );
    for x in 1..=2 {
        w.place(
            "redstone",
            BlockPos::new(x, 0, 0),
            Direction::Up,
            0.0,
            60.0,
            0.0,
        );
    }
    let support = BlockPos::new(6, 1, 0);
    let torch = BlockPos::new(6, 2, 0);
    let stone = w.id("stone", &[]);
    w.put(support, stone);
    let torch_state = w.id("torch", &[]);
    w.put(torch, torch_state);

    w.level.events.clear();
    let lever = BlockPos::new(0, 1, 0);
    assert_eq!(w.use_block(lever), InteractionResult::Success);
    assert_eq!(
        w.prop(note, "powered"),
        "true",
        "the wire powers the note block"
    );
    let events = game_event_sources(&w);
    assert!(
        events.contains(&("minecraft:block_activate", lever, true)),
        "the lever's own event has no source: {events:?}"
    );
    assert!(
        events.contains(&("minecraft:note_block_play", note, true)),
        "the powered note block's event has no source: {events:?}"
    );

    w.level.events.clear();
    assert!(w.f.behaviours.player_destroy_block(
        &mut w.level,
        &mut w.ticks,
        support,
        false,
        true,
        None
    ));
    assert_eq!(w.get(torch), w.id("air", &[]), "the torch lost its support");
    let events = game_event_sources(&w);
    assert!(
        events.contains(&("minecraft:block_destroy", support, false)),
        "the broken block's event names the player: {events:?}"
    );
    assert!(
        events.contains(&("minecraft:block_destroy", torch, true)),
        "the dropped torch's event has no source: {events:?}"
    );
}

#[test]
#[ignore = "daily"]
fn pistons_push_and_sticky_pistons_pull() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    let piston = w.id("sticky_piston", &[("facing", "east")]);
    let block = w.id("redstone_block", &[]);
    let dirt = w.id("dirt", &[]);
    let air = w.b().air();
    w.set(BlockPos::new(0, 1, 0), piston);
    w.set(BlockPos::new(1, 1, 0), dirt);
    w.set(BlockPos::new(-1, 1, 0), block);
    for _ in 0..4 {
        w.full_tick();
    }
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "extended"), "true");
    assert_eq!(
        w.name(BlockPos::new(1, 1, 0)),
        "piston_head[facing=east,short=false,type=sticky]"
    );
    assert_eq!(w.get(BlockPos::new(2, 1, 0)), dirt);
    assert!(w.ticks.moving_pistons.is_empty());
    w.set(BlockPos::new(-1, 1, 0), air);
    for _ in 0..4 {
        w.full_tick();
    }
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "extended"), "false");
    assert_eq!(
        w.get(BlockPos::new(1, 1, 0)),
        dirt,
        "the sticky piston pulled the block back"
    );
    assert_eq!(w.get(BlockPos::new(2, 1, 0)), air);
}

#[test]
#[ignore = "daily"]
fn refused_spread_keeps_fire_off_a_guarded_block() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    w.set(BlockPos::new(0, 0, 0), w.id("netherrack", &[]));
    let planks = w.id("oak_planks", &[]);
    w.set(BlockPos::new(1, 1, 0), planks);
    w.set(BlockPos::new(-1, 1, 0), planks);
    w.level.guarded.insert(BlockPos::new(1, 1, 0));
    w.set(BlockPos::new(0, 1, 0), w.id("fire", &[]));
    for _ in 0..4000 {
        w.tick();
    }
    assert_eq!(
        w.get(BlockPos::new(1, 1, 0)),
        planks,
        "the guarded planks never burn"
    );
    assert_ne!(
        w.get(BlockPos::new(-1, 1, 0)),
        planks,
        "the other planks burned"
    );
}

#[test]
#[ignore = "daily"]
fn refused_piston_move_leaves_the_piston_retracted() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    let piston = w.id("piston", &[("facing", "east")]);
    let block = w.id("redstone_block", &[]);
    let dirt = w.id("dirt", &[]);
    w.level.guarded.insert(BlockPos::new(2, 1, 0));
    w.set(BlockPos::new(0, 1, 0), piston);
    w.set(BlockPos::new(1, 1, 0), dirt);
    w.set(BlockPos::new(-1, 1, 0), block);
    for _ in 0..4 {
        w.full_tick();
    }
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "extended"), "false");
    assert_eq!(w.get(BlockPos::new(1, 1, 0)), dirt);
    assert_eq!(w.get(BlockPos::new(2, 1, 0)), w.b().air());
    assert!(w.ticks.moving_pistons.is_empty());
}

#[test]
#[ignore = "daily"]
fn refused_sticky_pull_keeps_the_block_and_sends_no_event() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    let piston = w.id("sticky_piston", &[("facing", "east")]);
    let block = w.id("redstone_block", &[]);
    let dirt = w.id("dirt", &[]);
    let air = w.b().air();
    w.set(BlockPos::new(0, 1, 0), piston);
    w.set(BlockPos::new(1, 1, 0), dirt);
    w.set(BlockPos::new(-1, 1, 0), block);
    for _ in 0..4 {
        w.full_tick();
    }
    assert_eq!(w.get(BlockPos::new(2, 1, 0)), dirt);
    w.level.guarded.insert(BlockPos::new(2, 1, 0));
    w.level.events.clear();
    w.set(BlockPos::new(-1, 1, 0), air);
    for _ in 0..4 {
        w.full_tick();
    }
    assert_eq!(w.prop(BlockPos::new(0, 1, 0), "extended"), "false");
    assert_eq!(w.get(BlockPos::new(1, 1, 0)), air);
    assert_eq!(w.get(BlockPos::new(2, 1, 0)), dirt, "the pull was refused");
    // Clients would replay a retraction event and pull the block anyway.
    let sent = w.level.events.iter().any(
        |e| matches!(e, LevelEvent::BlockEntityEvent { pos, .. } if *pos == BlockPos::new(0, 1, 0)),
    );
    assert!(!sent, "no retraction event for a refused pull");
}

/// TntBlock.prime returns false on a client: neither the entity, the removal,
/// nor its random push may be predicted while replaying a piston update.
#[test]
#[ignore = "daily"]
fn tnt_duper_3856_client_neighbor_does_not_prime_or_remove_tnt() {
    let mut w = world!();
    let f = w.f;
    w.level.client_side = true;
    let pos = BlockPos::new(0, 1, 0);
    let tnt = w.id("tnt", &[]);
    let power = w.id("redstone_block", &[]);
    w.put(pos, tnt);
    w.put(pos.offset(1, 0, 0), power);
    let mut random = w.level.random.clone();
    f.behaviours.handle_neighbor_changed(
        &mut w.level,
        &mut w.ticks,
        pos,
        f.behaviours.block(power),
    );
    assert_eq!(w.get(pos), tnt, "client must wait for server block changes");
    assert!(
        w.level.events.is_empty(),
        "client must not emit TNT effects"
    );
    assert_eq!(w.level.random.next_long(), random.next_long());
}

/// RedStoneWireBlock.neighborChanged works out the wire's power only when
/// `!level.isClientSide()`: a client's wire keeps the power the server sent.
/// A client that moved the redstone block away from its wire (the piston
/// event it replays) turned the wire off itself, a tick before the server, so
/// a piston clock's wire never showed lit (#16864). The server still does.
#[test]
#[ignore = "daily"]
fn a_client_wire_keeps_the_servers_power_when_a_neighbour_changes() {
    for client in [true, false] {
        let mut w = world!();
        let f = w.f;
        w.level.client_side = client;
        let pos = BlockPos::new(0, 1, 0);
        w.put(pos.offset(0, -1, 0), w.id("stone", &[]));
        w.put(pos, w.id("redstone_wire", &[("power", "15")]));
        let air = w.id("air", &[]);
        f.behaviours.handle_neighbor_changed(
            &mut w.level,
            &mut w.ticks,
            pos,
            f.behaviours.block(air),
        );
        let expected = if client { "15" } else { "0" };
        assert_eq!(w.prop(pos, "power"), expected, "client={client}");
    }
}

/// RedStoneWireBlock.affectNeighborsAfterRemoval takes a `ServerLevel`: only a
/// server's removed wire works out its neighbours' power and notifies them.
/// A client's (a wire a replayed piston destroys) leaves the wire beside it at
/// the power the server sent and notifies nothing (#16864).
#[test]
#[ignore = "daily"]
fn a_client_wire_removed_leaves_its_neighbours_alone() {
    struct Heard {
        inner: TestLevel,
        seen: RefCell<Vec<BlockPos>>,
    }
    impl crate::level::BlockEntityNeighbors for Heard {}
    impl LevelAccess for Heard {
        forward_level_access!();
        fn is_client_side(&self) -> bool {
            self.inner.client_side
        }
        fn observe_neighbor_changed(
            &mut self,
            _: &mut Ticks,
            pos: BlockPos,
            _: BlockStateId,
            _: BlockId,
            _: bool,
        ) -> bool {
            self.seen.borrow_mut().push(pos);
            false
        }
    }
    let w = world!();
    let b = w.b();
    let stone = w.id("stone", &[]);
    let removed = w.id("redstone_wire", &[("power", "15")]);
    let beside = w.id("redstone_wire", &[("power", "14")]);
    let (gone, kept) = (BlockPos::new(0, 1, 0), BlockPos::new(1, 1, 0));
    for client in [true, false] {
        let mut level = Heard {
            inner: TestLevel::new(b),
            seen: RefCell::new(Vec::new()),
        };
        level.inner.client_side = client;
        for pos in [gone, kept] {
            level.set_raw(pos.offset(0, -1, 0), stone);
        }
        level.set_raw(kept, beside);
        let mut ticks = Ticks::new(0);
        b.sim(&mut level, &mut ticks)
            .affect_neighbors_after_removal(removed, gone, false);
        let power = b.table.int(level.block_state(kept), b.props.power);
        let heard = level.seen.borrow().len();
        if client {
            assert_eq!(power, 14, "a client's wire keeps the server's power");
            assert_eq!(heard, 0, "a client's removed wire notifies nothing");
        } else {
            assert_eq!(power, 0, "the server works the power out again");
            assert!(heard > 0);
        }
    }
}

#[test]
#[ignore = "daily"]
fn tnt_duper_3856_client_placement_does_not_prime_tnt() {
    let mut w = world!();
    w.level.client_side = true;
    let pos = BlockPos::new(0, 1, 0);
    let tnt = w.id("tnt", &[]);
    let power = w.id("redstone_block", &[]);
    w.put(pos.offset(1, 0, 0), power);
    w.set(pos, tnt);
    assert_eq!(w.get(pos), tnt);
    assert!(w.level.events.is_empty());
}

/// `LevelChunk.setBlockState` runs `onPlace` on the server only, and
/// `Level.blockUpdated` (the neighbour report of a set) does nothing on a
/// client: a client's copy of the level takes the state the server sent and
/// waits for the server's own block events. Shape updates, which both sides
/// run, still keep it consistent.
#[test]
#[ignore = "daily"]
fn a_client_placement_runs_no_on_place_and_no_neighbour_report() {
    let mut w = world!();
    w.level.client_side = true;
    w.floor(0, 3, "stone");
    let fire_pos = BlockPos::new(0, 1, 0);
    let door_pos = BlockPos::new(2, 1, 0);
    let door = w.id(
        "oak_door",
        &[
            ("half", "lower"),
            ("facing", "east"),
            ("hinge", "left"),
            ("open", "false"),
            ("powered", "false"),
        ],
    );
    w.put(door_pos, door);
    assert!(w.set(fire_pos, w.id("fire", &[])));
    assert_eq!(
        w.ticks.blocks.count(),
        0,
        "onPlace runs on a server only: no client-side fire tick"
    );
    assert!(w.set(fire_pos.offset(1, 0, 0), w.id("redstone_block", &[])));
    assert_eq!(
        w.prop(door_pos, "open"),
        "false",
        "a client takes no neighbour report from a set: the door stays as the server left it"
    );
}

#[test]
#[ignore = "daily"]
fn tnt_duper_3856_server_still_primes_each_powered_tnt() {
    let mut w = world!();
    let tnt = w.id("tnt", &[]);
    let power = w.id("redstone_block", &[]);
    for pos in [BlockPos::new(0, 1, 0), BlockPos::new(0, 1, 3)] {
        w.put(pos.offset(1, 0, 0), power);
        w.set(pos, tnt);
        assert_eq!(w.get(pos), w.b().air());
        assert_eq!(
            w.level
                .events
                .iter()
                .filter(|e| matches!(e, LevelEvent::PrimeTnt { pos: p, .. } if *p == pos))
                .count(),
            1,
        );
    }
}

/// With `tnt_explodes` off `TntBlock.prime` lights no fuse, and each caller
/// does what vanilla's does with that answer: a powered TNT stays
/// (`neighborChanged` removes it only after a prime), a TNT the fire burns is
/// gone (`FireBlock.checkBurnOut` replaces it first), and a broken unstable
/// TNT is gone (`playerWillDestroy`, then the break). No prime is announced,
/// so nothing puts the burnt or broken TNT back.
#[test]
#[ignore = "daily"]
fn with_tnt_explodes_off_only_a_powered_tnt_stays() {
    let mut w = world!();
    w.level.rules.tnt_explodes = false;
    w.floor(0, 10, "stone");
    let air = w.b().air();
    let tnt = w.id("tnt", &[]);
    let powered = BlockPos::new(5, 1, 5);
    w.put(powered.offset(1, 0, 0), w.id("redstone_block", &[]));
    w.set(powered, tnt);
    assert_eq!(
        w.get(powered),
        tnt,
        "a refused prime leaves the powered TNT"
    );

    let unstable = BlockPos::new(-5, 1, -5);
    w.put(unstable, w.id("tnt", &[("unstable", "true")]));
    assert!(w.f.behaviours.player_destroy_block(
        &mut w.level,
        &mut w.ticks,
        unstable,
        false,
        true,
        None
    ));
    assert_eq!(w.get(unstable), air, "the broken unstable TNT is gone");

    w.set(BlockPos::new(0, 0, 0), w.id("netherrack", &[]));
    let burning = [BlockPos::new(1, 1, 0), BlockPos::new(-1, 1, 0)];
    for pos in burning {
        w.set(pos, tnt);
    }
    w.set(BlockPos::new(0, 1, 0), w.id("fire", &[]));
    for _ in 0..4000 {
        w.tick();
    }
    for pos in burning {
        assert_ne!(w.get(pos), tnt, "the fire burned the TNT at {pos:?} away");
    }
    assert!(
        !w.level
            .events
            .iter()
            .any(|e| matches!(e, LevelEvent::PrimeTnt { .. })),
        "no prime is announced with the rule off"
    );
}

/// Breaking a wall torch next to a BUD-powered TNT updates the old block while
/// the piston already holds its saved state. This vanilla duplication must
/// continue to work on the server, without a second TNT from the client.
#[test]
#[ignore = "daily"]
fn tnt_duper_3856_piston_keeps_original_and_primes_one_tnt() {
    let f = fixture();
    for client in [false, true] {
        let mut w = World::new(f);
        w.level.client_side = client;
        let base = BlockPos::new(0, 2, 0);
        let piston = w.id("sticky_piston", &[("facing", "east")]);
        let slime = w.id("slime_block", &[]);
        let tnt = w.id("tnt", &[]);
        let torch = w.id("wall_torch", &[("facing", "north")]);
        let power = w.id("redstone_block", &[]);
        w.put(base, piston);
        w.put(base.offset(1, 0, 0), slime);
        w.put(base.offset(2, 0, 0), slime);
        w.put(base.offset(2, -1, 0), slime);
        w.put(base.offset(2, -1, -1), tnt);
        w.put(base.offset(2, 0, -1), torch);
        // Raw writes model a powered TNT that has not received an update yet.
        w.put(base.offset(2, -1, -2), power);
        w.put(base.offset(-1, 0, 0), power);
        if client {
            assert!(f.behaviours.client_block_event(
                &mut w.level,
                &mut w.ticks,
                base,
                0,
                Direction::East as i32
            ));
        } else {
            f.behaviours.handle_neighbor_changed(
                &mut w.level,
                &mut w.ticks,
                base,
                f.behaviours.block(power),
            );
            // The event runs inside the level tick's `handlingTick`
            // (ServerLevel.java:360-412).
            w.ticks.begin_handling_tick();
            f.behaviours.run_block_events(&mut w.level, &mut w.ticks);
            w.ticks.end_handling_tick();
        }
        let primed = w
            .level
            .events
            .iter()
            .filter(|e| matches!(e, LevelEvent::PrimeTnt { .. }))
            .count();
        assert_eq!(primed, usize::from(!client), "client={client}");
        for _ in 0..10 {
            w.level.time += 1;
            if client {
                f.behaviours
                    .client_tick_block_entities(&mut w.level, &mut w.ticks);
            } else {
                f.behaviours.tick_block_entities(&mut w.level, &mut w.ticks);
            }
        }
        assert_eq!(
            w.get(base.offset(3, -1, -1)),
            tnt,
            "original must survive, client={client}"
        );
        assert_eq!(
            w.level
                .events
                .iter()
                .filter(|e| matches!(e, LevelEvent::PrimeTnt { .. }))
                .count(),
            usize::from(!client)
        );
    }
}

/// `TntBlock.prime` draws the push angle only in `new PrimedTnt`, i.e. after
/// the `tnt_explodes` rule has accepted the prime: with the rule off, vanilla
/// leaves the level random untouched.
#[test]
#[ignore = "daily"]
fn a_refused_tnt_prime_does_not_draw_the_level_random() {
    let mut w = world!();
    let mut control = world!();
    w.level.rules.tnt_explodes = false;
    let pos = BlockPos::new(0, 1, 0);
    {
        let mut sim = w.b().sim(&mut w.level, &mut w.ticks);
        assert!(!sim.prime_tnt(pos));
    }
    assert_eq!(
        w.level.random.next_double(),
        control.level.random.next_double(),
        "the refused prime advanced the level random"
    );
}

/// An accepted prime draws the push angle as it happens (`new PrimedTnt`), so
/// a block update after it in the same tick sees the random one draw on.
#[test]
#[ignore = "daily"]
fn an_accepted_tnt_prime_draws_the_push_angle_as_it_primes() {
    let mut w = world!();
    let mut control = world!();
    let pos = BlockPos::new(0, 1, 0);
    {
        let mut sim = w.b().sim(&mut w.level, &mut w.ticks);
        assert!(sim.prime_tnt(pos));
    }
    let expected = control.level.random.next_double() * f64::from(std::f32::consts::TAU);
    let rot = w.level.events.iter().find_map(|e| match e {
        LevelEvent::PrimeTnt { pos: p, rot } if *p == pos => Some(*rot),
        _ => None,
    });
    assert_eq!(rot, Some(expected));
    assert_eq!(
        w.level.random.next_double(),
        control.level.random.next_double(),
        "the prime drew more than the push angle"
    );
}

/// `ServerLevel.runBlockEvents` reports a handled event for the clients
/// (`ClientboundBlockEventPacket`), carrying the block the event named.
#[test]
#[ignore = "daily"]
fn a_handled_block_event_reaches_the_clients() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    let piston = w.id("piston", &[("facing", "east")]);
    let block = w.id("redstone_block", &[]);
    w.set(BlockPos::new(0, 1, 0), piston);
    w.set(BlockPos::new(-1, 1, 0), block);
    w.level.events.clear();
    w.full_tick();
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::BlockEntityEvent {
            pos,
            state,
            a: 0,
            ..
        } if *pos == BlockPos::new(0, 1, 0) && *state == piston
    )));
}

/// `ClientLevel.blockEvent`: the client re-runs `triggerEvent` on its own
/// level, which builds the moving block entities a piston's `moveBlocks`
/// makes, and ticks them to the placed block.
#[test]
#[ignore = "daily"]
fn a_client_replays_a_pistons_block_event() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    let piston = w.id("sticky_piston", &[("facing", "east")]);
    let dirt = w.id("dirt", &[]);
    let block = w.id("redstone_block", &[]);
    w.put(BlockPos::new(0, 1, 0), piston);
    w.put(BlockPos::new(1, 1, 0), dirt);
    w.put(BlockPos::new(-1, 1, 0), block);
    w.f.behaviours.client_block_event(
        &mut w.level,
        &mut w.ticks,
        BlockPos::new(0, 1, 0),
        0,
        Direction::East as i32,
    );
    assert!(
        w.ticks
            .moving_pistons
            .iter()
            .any(|(p, _)| *p == BlockPos::new(2, 1, 0))
    );
    for _ in 0..3 {
        w.level.time += 1;
        w.f.behaviours
            .client_tick_block_entities(&mut w.level, &mut w.ticks);
    }
    assert_eq!(w.get(BlockPos::new(2, 1, 0)), dirt);
    assert_eq!(
        w.name(BlockPos::new(1, 1, 0)),
        "piston_head[facing=east,short=false,type=sticky]"
    );
    assert!(w.ticks.moving_pistons.is_empty());
}

/// MC-254385: a client that predicted a piston facing elsewhere than the
/// server's replays the extension on its own piston, then takes the server's
/// base without shape updates. The head it pushed can't survive there, but
/// `Block.updateOrDestroy` destroys nothing on a client, so it stays.
#[test]
#[ignore = "daily"]
fn a_client_keeps_the_head_of_a_piston_the_server_turned() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    w.level.client_side = true;
    let base = BlockPos::new(0, 1, 0);
    let east = w.id("piston", &[("facing", "east")]);
    let north = w.id("piston", &[("facing", "north"), ("extended", "true")]);
    let block = w.id("redstone_block", &[]);
    w.put(base, east);
    w.put(BlockPos::new(-1, 1, 0), block);
    assert!(w.f.behaviours.client_block_event(
        &mut w.level,
        &mut w.ticks,
        base,
        0,
        Direction::North as i32,
    ));
    // The server's state on the acknowledgement (flags 19: no shape updates).
    w.put(base, north);
    for _ in 0..10 {
        w.level.time += 1;
        w.f.behaviours
            .client_tick_block_entities(&mut w.level, &mut w.ticks);
    }
    assert_eq!(
        w.name(BlockPos::new(1, 1, 0)),
        "piston_head[facing=east,short=false,type=normal]"
    );
}

/// A client's copy of a move doesn't start the pistons the moved block
/// powers (`checkIfExtend` is server-only): their own block events come from
/// the server.
#[test]
#[ignore = "daily"]
fn a_client_replay_starts_no_other_piston() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    w.level.client_side = true;
    let piston = w.id("piston", &[("facing", "east")]);
    let block = w.id("redstone_block", &[]);
    let up = w.id("piston", &[("facing", "up")]);
    w.put(BlockPos::new(0, 1, 0), piston);
    w.put(BlockPos::new(1, 1, 0), block);
    w.put(BlockPos::new(2, 2, 0), up);
    w.f.behaviours.client_block_event(
        &mut w.level,
        &mut w.ticks,
        BlockPos::new(0, 1, 0),
        0,
        Direction::East as i32,
    );
    for _ in 0..10 {
        w.level.time += 1;
        w.f.behaviours
            .client_tick_block_entities(&mut w.level, &mut w.ticks);
    }
    assert_eq!(w.get(BlockPos::new(2, 1, 0)), block);
    assert_eq!(w.get(BlockPos::new(2, 2, 0)), up);
    assert!(w.ticks.moving_pistons.is_empty());
    assert!(w.ticks.block_events.is_empty());
}

#[test]
#[ignore = "daily"]
fn dripstone_fills_cauldrons() {
    let mut w = world!();
    let block = w.id("dripstone_block", &[]);
    let water = w.id("water", &[]);
    let tip = w.id(
        "pointed_dripstone",
        &[("vertical_direction", "down"), ("thickness", "tip")],
    );
    let cauldron = w.id("cauldron", &[]);
    w.put(BlockPos::new(0, 11, 0), water);
    w.put(BlockPos::new(0, 10, 0), block);
    w.put(BlockPos::new(0, 9, 0), tip);
    w.put(BlockPos::new(0, 5, 0), cauldron);
    for _ in 0..100 {
        w.b()
            .random_tick(&mut w.level, &mut w.ticks, BlockPos::new(0, 9, 0));
    }
    for _ in 0..80 {
        w.tick();
    }
    assert_eq!(w.name(BlockPos::new(0, 5, 0)), "water_cauldron[level=1]");
}

/// `PointedDripstoneBlock.canGrow`: the fluid two blocks above the tip must be
/// water AND a source (`FluidState.is(Fluids.WATER)` and `isSource`), so
/// flowing and falling water, which are other fluids of the family, grow nothing.
#[test]
#[ignore = "daily"]
fn a_dripstone_tip_grows_only_under_a_water_source() {
    let mut w = world!();
    let block = w.id("dripstone_block", &[]);
    let tip = w.id(
        "pointed_dripstone",
        &[("vertical_direction", "down"), ("thickness", "tip")],
    );
    let stone = w.id("stone", &[]);
    let top = BlockPos::new(0, 9, 0);
    // Whether any pointed dripstone stands in the column besides the first tip.
    let grown = |w: &World| {
        (0..9).any(|y| {
            w.name(BlockPos::new(0, y, 0))
                .starts_with("pointed_dripstone")
        })
    };
    for (level, expect) in [("0", true), ("1", false), ("8", false)] {
        w.put(BlockPos::new(0, 11, 0), w.id("water", &[("level", level)]));
        w.put(BlockPos::new(0, 10, 0), block);
        w.put(top, tip);
        w.put(BlockPos::new(0, 2, 0), stone);
        for y in 0..9 {
            if y != 2 {
                w.put(BlockPos::new(0, y, 0), w.id("air", &[]));
            }
        }
        for _ in 0..4000 {
            w.b().random_tick(&mut w.level, &mut w.ticks, top);
        }
        assert_eq!(grown(&w), expect, "water level {level}");
    }
}

#[test]
#[ignore = "daily"]
fn a_level_can_answer_for_a_blocks_signal() {
    let mut w = world!();
    let source = BlockPos::new(0, 1, 0);
    let beside = BlockPos::new(-1, 1, 0);
    let above = BlockPos::new(0, 2, 0);
    let conductor = BlockPos::new(1, 1, 0);
    let past_it = BlockPos::new(2, 1, 0);
    let gold = w.id("gold_block", &[]);
    let stone = w.id("stone", &[]);
    w.set(source, gold);
    w.set(conductor, stone);
    let read = |w: &World, pos| {
        w.f.behaviours
            .signals(&w.level, &w.ticks)
            .best_neighbor_signal(pos)
    };
    assert_eq!(read(&mut w, beside), 0, "gold gives nothing by itself");

    // A weak signal reaches what touches it, and stops at a conductor.
    w.level.signals.insert(source, (7, 0, None));
    assert_eq!(read(&mut w, beside), 7);
    assert_eq!(read(&mut w, past_it), 0);

    // A direct signal passes through the conductor.
    w.level.signals.insert(source, (7, 15, None));
    assert_eq!(read(&mut w, past_it), 15);

    // One side only: `Down` is the direction read by the block above.
    w.level
        .signals
        .insert(source, (9, 0, Some(Direction::Down)));
    assert_eq!(read(&mut w, above), 9);
    assert_eq!(read(&mut w, beside), 0);

    // Vanilla's sources go through the same answer untouched.
    w.level.signals.clear();
    let redstone = w.id("redstone_block", &[]);
    w.set(source, redstone);
    assert_eq!(read(&mut w, beside), 15);
}

#[test]
#[ignore = "daily"]
fn a_level_can_answer_for_a_blocks_comparator_output() {
    let mut w = world!();
    w.floor(0, 4, "stone");
    let block = BlockPos::new(0, 1, 0);
    let comparator = BlockPos::new(1, 1, 0);
    let after = BlockPos::new(2, 1, 0);
    // A comparator facing west reads the block west of it.
    let facing_west = w.id("comparator", &[("facing", "west")]);
    w.set(comparator, facing_west);
    let read = |w: &mut World| {
        for _ in 0..4 {
            w.full_tick();
        }
        w.f.behaviours
            .signals(&w.level, &w.ticks)
            .best_neighbor_signal(after)
    };
    let gold = w.id("gold_block", &[]);
    w.level.analog.insert(block, 9);
    w.set(block, gold);
    assert_eq!(read(&mut w), 0, "gold has no output of its own");

    // Placing a block that says it has one tells the comparator, as Level.setBlock does.
    w.level.analog_states.insert(gold);
    w.set(block, w.id("stone", &[]));
    w.set(block, gold);
    assert_eq!(read(&mut w), 9);

    // An output that changes without the block: updateNeighbourForOutputSignal.
    w.level.analog.insert(block, 4);
    assert_eq!(read(&mut w), 9, "nothing told the comparator yet");
    w.f.behaviours
        .update_neighbour_for_output_signal(&mut w.level, &mut w.ticks, block);
    assert_eq!(read(&mut w), 4);

    // Behind a conductor, and out of range answers are clamped.
    let further = BlockPos::new(-1, 1, 0);
    w.set(block, w.id("stone", &[]));
    w.level.analog.insert(further, 40);
    w.set(further, gold);
    assert_eq!(read(&mut w), 15);
}

#[test]
#[ignore = "daily"]
fn sculk_sensor_phases_and_signal() {
    let mut w = world!();
    w.floor(0, 6, "stone");
    let pos = BlockPos::new(0, 1, 0);
    let sensor = w.id("sculk_sensor", &[]);
    w.set(pos, sensor);
    assert!(w.b().sculk_sensor_can_activate(w.get(pos)));
    w.f.behaviours
        .sculk_sensor_activate(&mut w.level, &mut w.ticks, pos, 11, None);
    assert_eq!(w.prop(pos, "sculk_sensor_phase"), "active");
    assert_eq!(w.prop(pos, "power"), "11");
    // The sensor powers the block below it from the top.
    let below = BlockPos::new(0, 0, 0);
    assert_eq!(
        w.f.behaviours
            .best_neighbor_signal(&mut w.level, &mut w.ticks, below),
        11,
        "the block under an active sensor receives its power"
    );
    for _ in 0..29 {
        w.tick();
    }
    assert_eq!(w.prop(pos, "sculk_sensor_phase"), "active");
    w.tick();
    assert_eq!(w.prop(pos, "sculk_sensor_phase"), "cooldown");
    assert_eq!(w.prop(pos, "power"), "0");
    for _ in 0..10 {
        w.tick();
    }
    assert_eq!(w.prop(pos, "sculk_sensor_phase"), "inactive");
}

#[test]
#[ignore = "daily"]
fn calibrated_sensor_is_active_for_ten_ticks() {
    let mut w = world!();
    w.floor(0, 6, "stone");
    let pos = BlockPos::new(0, 1, 0);
    let sensor = w.id("calibrated_sculk_sensor", &[("facing", "north")]);
    w.set(pos, sensor);
    w.f.behaviours
        .sculk_sensor_activate(&mut w.level, &mut w.ticks, pos, 4, None);
    for _ in 0..9 {
        w.tick();
    }
    assert_eq!(w.prop(pos, "sculk_sensor_phase"), "active");
    w.tick();
    assert_eq!(w.prop(pos, "sculk_sensor_phase"), "cooldown");
    // The block behind (south) feeds the calibration signal.
    let source = w.id("redstone_block", &[]);
    w.set(BlockPos::new(0, 1, 1), source);
    assert_eq!(
        w.f.behaviours
            .calibrated_back_signal(&mut w.level, &mut w.ticks, pos),
        15
    );
}

#[test]
#[ignore = "daily"]
fn sculk_charge_spreads_veins_and_sculk() {
    let mut w = world!();
    w.floor(0, 12, "stone");
    w.floor(-1, 12, "stone");
    let origin = BlockPos::new(0, 1, 0);
    let catalyst = w.id("sculk_catalyst", &[]);
    w.put(origin, catalyst);
    let mut spreader = sculk::SculkSpreader::default();
    spreader.add_cursors(BlockPos::new(2, 1, 0), 40);
    assert_eq!(spreader.cursors.len(), 1);
    for _ in 0..80 {
        w.f.behaviours.sculk_update_cursors(
            &mut w.level,
            &mut w.ticks,
            &mut spreader,
            origin,
            true,
        );
    }
    let sculk = w.id("sculk", &[]);
    let found = (-12..=12)
        .flat_map(|x| (-12..=12).map(move |z| BlockPos::new(x, 0, z)))
        .filter(|p| w.get(*p) == sculk)
        .count();
    assert!(found > 0, "the charge turned stone into sculk");
    assert!(
        w.level
            .events
            .iter()
            .any(|e| matches!(e, LevelEvent::LevelEvent { id: 3006, .. })),
        "charge particles are reported"
    );
}

#[test]
#[ignore = "daily"]
fn shrieker_responds_when_the_shriek_ends() {
    let mut w = world!();
    w.floor(0, 6, "stone");
    let pos = BlockPos::new(0, 1, 0);
    let shrieker = w.id("sculk_shrieker", &[("can_summon", "true")]);
    w.set(pos, shrieker);
    w.f.behaviours
        .sculk_shrieker_shriek(&mut w.level, &mut w.ticks, pos, None);
    assert_eq!(w.prop(pos, "shrieking"), "true");
    for _ in 0..89 {
        w.tick();
    }
    assert_eq!(w.prop(pos, "shrieking"), "true");
    w.tick();
    assert_eq!(w.prop(pos, "shrieking"), "false");
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::BlockEvent {
            kind: "shrieker_respond",
            ..
        }
    )));
}

#[test]
#[ignore = "daily"]
fn catalyst_bloom_lasts_eight_ticks() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let catalyst = w.id("sculk_catalyst", &[]);
    w.set(pos, catalyst);
    w.f.behaviours
        .sculk_catalyst_bloom(&mut w.level, &mut w.ticks, pos, None);
    assert_eq!(w.prop(pos, "bloom"), "true");
    for _ in 0..7 {
        w.tick();
    }
    assert_eq!(w.prop(pos, "bloom"), "true");
    w.tick();
    assert_eq!(w.prop(pos, "bloom"), "false");
}

#[test]
#[ignore = "daily"]
fn a_supplied_pulse_length_replaces_the_vanilla_one() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let catalyst = w.id("sculk_catalyst", &[]);
    w.set(pos, catalyst);
    w.f.behaviours
        .sculk_catalyst_bloom(&mut w.level, &mut w.ticks, pos, Some(2));
    assert_eq!(w.prop(pos, "bloom"), "true");
    w.tick();
    assert_eq!(w.prop(pos, "bloom"), "true");
    w.tick();
    assert_eq!(w.prop(pos, "bloom"), "false");
}

#[test]
#[ignore = "daily"]
fn placing_and_breaking_report_the_affected_state() {
    let mut w = world!();
    w.floor(0, 4, "stone");
    let wool = w.id("white_wool", &[]);
    let placed = w.place(
        "white_wool",
        BlockPos::new(0, 0, 0),
        Direction::Up,
        0.0,
        0.0,
        0.0,
    );
    assert!(matches!(placed, PlaceOutcome::Placed { .. }));
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::GameEvent { event: "minecraft:block_place", state: Some(s), .. } if *s == wool
    )));
    w.level.events.clear();
    w.f.behaviours
        .destroy_block(&mut w.level, &mut w.ticks, BlockPos::new(0, 1, 0), false);
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::GameEvent { event: "minecraft:block_destroy", state: Some(s), .. } if *s == wool
    )));
    // Block.playerWillDestroy posts it with the player and the broken state too.
    w.set(BlockPos::new(0, 1, 0), wool);
    w.level.events.clear();
    assert!(w.f.behaviours.player_destroy_block(
        &mut w.level,
        &mut w.ticks,
        BlockPos::new(0, 1, 0),
        false,
        true,
        None
    ));
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::GameEvent { event: "minecraft:block_destroy", state: Some(s), sourceless: false, .. }
            if *s == wool
    )));
    // TripWireBlock.playerWillDestroy: shears disarm the string in the world first, but hand
    // `Block.playerWillDestroy` the state they were given: its particles and game event carry the
    // armed string, not the disarmed one the world now holds.
    let pos = BlockPos::new(1, 1, 0);
    let armed = w.id("tripwire", &[]);
    let disarmed = w.id("tripwire", &[("disarmed", "true")]);
    assert_ne!(armed, disarmed);
    w.set(pos, disarmed);
    w.level.events.clear();
    assert!(w.f.behaviours.player_destroy_block_as(
        &mut w.level,
        &mut w.ticks,
        pos,
        armed,
        false,
        true,
        None
    ));
    let destroyed: Vec<_> = (w.level.events.iter())
        .filter_map(|e| match e {
            LevelEvent::GameEvent {
                event: "minecraft:block_destroy",
                state,
                ..
            } => Some(*state),
            _ => None,
        })
        .collect();
    assert_eq!(destroyed, [Some(armed)]);
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::LevelEvent { id: 2001, pos: at, data, .. } if *at == pos && *data == armed.0 as i32
    )));
}

#[test]
#[ignore = "daily"]
fn an_opening_eyeblossom_reports_the_state_it_left() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    w.put(pos, w.id("closed_eyeblossom", &[]));
    w.level.day_time = 14_000;
    w.level.events.clear();
    let state = w.get(pos);
    w.b()
        .sim(&mut w.level, &mut w.ticks)
        .eyeblossom_tick(state, pos, false);
    let opened = w.id("open_eyeblossom", &[]);
    assert_eq!(w.get(pos), opened);
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::GameEvent { event: "minecraft:block_change", state: Some(s), pos: p, .. }
        if *s == state && *p == pos
    )));
}

#[test]
#[ignore = "daily"]
fn a_dried_ghast_reports_the_hydration_it_left() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    for (hydration, wet, next) in [("0", "true", "1"), ("1", "false", "0")] {
        let state = w.id(
            "dried_ghast",
            &[("hydration", hydration), ("waterlogged", wet)],
        );
        w.put(pos, state);
        w.level.events.clear();
        w.b()
            .sim(&mut w.level, &mut w.ticks)
            .dried_ghast_tick(state, pos);
        let expected = w.id("dried_ghast", &[("hydration", next), ("waterlogged", wet)]);
        assert_eq!(w.get(pos), expected);
        assert!(w.level.events.iter().any(|e| matches!(
            e,
            LevelEvent::GameEvent { event: "minecraft:block_change", state: Some(s), pos: p, .. }
            if *s == state && *p == pos
        )));
    }
}

#[test]
#[ignore = "daily"]
fn a_hatching_turtle_egg_reports_its_states() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    w.put(BlockPos::new(0, 0, 0), w.id("sand", &[]));
    // Inside the dawn window the hatch chance is 1.
    w.level.day_time = 21_500;
    let crack = |w: &mut World| {
        let state = w.get(pos);
        w.b()
            .sim(&mut w.level, &mut w.ticks)
            .turtle_egg_tick(state, pos);
    };
    let cracked = w.id("turtle_egg", &[("eggs", "1"), ("hatch", "1")]);
    let fresh = w.id("turtle_egg", &[("eggs", "1"), ("hatch", "0")]);
    w.put(pos, fresh);
    w.level.events.clear();
    crack(&mut w);
    assert_eq!(w.get(pos), cracked);
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::GameEvent { event: "minecraft:block_change", state: Some(s), pos: p, .. }
        if *s == fresh && *p == pos
    )));
    let ripe = w.id("turtle_egg", &[("eggs", "1"), ("hatch", "2")]);
    w.put(pos, ripe);
    w.level.events.clear();
    crack(&mut w);
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::GameEvent { event: "minecraft:block_destroy", state: Some(s), pos: p, .. }
        if *s == ripe && *p == pos
    )));
}

#[test]
#[ignore = "daily"]
fn turning_farmland_to_its_base_reports_the_base_state() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let state = w.id("farmland", &[("moisture", "0")]);
    w.put(pos, state);
    w.level.events.clear();
    w.b()
        .sim(&mut w.level, &mut w.ticks)
        .turn_to_base_block(pos, state);
    let dirt = w.id("dirt", &[]);
    assert_eq!(w.get(pos), dirt);
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::GameEvent { event: "minecraft:block_change", state: Some(s), pos: p, .. }
        if *s == dirt && *p == pos
    )));
}

#[test]
#[ignore = "daily"]
fn extracting_a_composter_reports_the_emptied_state() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    w.put(pos, w.id("composter", &[("level", "7")]));
    w.level.events.clear();
    w.f.behaviours
        .composter_extract(&mut w.level, &mut w.ticks, pos);
    let emptied = w.id("composter", &[("level", "0")]);
    assert_eq!(w.get(pos), emptied);
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::GameEvent { event: "minecraft:block_change", state: Some(s), pos: p, .. }
        if *s == emptied && *p == pos
    )));
}

#[test]
#[ignore = "daily"]
fn dripstone_turning_mud_to_clay_reports_the_clay_state() {
    let mut w = world!();
    let mud = BlockPos::new(0, 11, 0);
    w.put(mud, w.id("mud", &[]));
    w.put(BlockPos::new(0, 10, 0), w.id("dripstone_block", &[]));
    w.put(
        BlockPos::new(0, 9, 0),
        w.id(
            "pointed_dripstone",
            &[("vertical_direction", "down"), ("thickness", "tip")],
        ),
    );
    w.level.events.clear();
    for _ in 0..200 {
        if w.name(mud) == "clay" {
            break;
        }
        w.b()
            .random_tick(&mut w.level, &mut w.ticks, BlockPos::new(0, 9, 0));
    }
    let clay = w.id("clay", &[]);
    assert_eq!(w.get(mud), clay);
    assert!(w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::GameEvent { event: "minecraft:block_change", state: Some(s), pos: p, .. }
        if *s == clay && *p == mud
    )));
}

#[test]
#[ignore = "daily"]
fn dispenser_buckets_pick_up_and_empty() {
    let mut w = world!();
    let at = BlockPos::new(0, 10, 0);
    // A dispenser has no hit result: nothing beside to try.
    let empty = |w: &mut World, content, sound: &str, creative| {
        w.f.behaviours
            .bucket_empty(
                &mut w.level,
                &mut w.ticks,
                at,
                None,
                content,
                sound,
                false,
                creative,
            )
            .is_some()
    };
    let water = w.id("water", &[("level", "0")]);
    w.put(at, water);
    let picked = w.b().bucket_pickup(&mut w.level, &mut w.ticks, at, false);
    assert_eq!(picked, Some("minecraft:water_bucket"));
    assert_eq!(w.get(at), w.b().air());
    // Flowing water gives nothing.
    let flowing = w.id("water", &[("level", "3")]);
    w.put(at, flowing);
    assert_eq!(
        w.b().bucket_pickup(&mut w.level, &mut w.ticks, at, false),
        None
    );
    // A waterlogged slab is drained and stays a slab.
    let slab = w.id("oak_slab", &[("waterlogged", "true")]);
    w.put(at, slab);
    assert_eq!(
        w.b().bucket_pickup(&mut w.level, &mut w.ticks, at, false),
        Some("minecraft:water_bucket")
    );
    assert_eq!(w.prop(at, "waterlogged"), "false");
    // Powder snow comes up as its bucket.
    let snow = w.id("powder_snow", &[]);
    w.put(at, snow);
    assert_eq!(
        w.b().bucket_pickup(&mut w.level, &mut w.ticks, at, false),
        Some("minecraft:powder_snow_bucket")
    );
    // A barrier only a creative player fills or drains.
    let barrier = w.id("barrier", &[]);
    w.put(at, barrier);
    let sound = "minecraft:item.bucket.empty";
    let content = BucketContent::Fluid(crate::fluid::FluidKind::Water);
    assert!(!empty(&mut w, content, sound, false));
    assert_eq!(w.prop(at, "waterlogged"), "false");
    assert!(empty(&mut w, content, sound, true));
    assert_eq!(w.prop(at, "waterlogged"), "true");
    assert_eq!(
        w.b().bucket_pickup(&mut w.level, &mut w.ticks, at, false),
        None
    );
    assert_eq!(
        w.b().bucket_pickup(&mut w.level, &mut w.ticks, at, true),
        Some("minecraft:water_bucket")
    );
    assert_eq!(w.prop(at, "waterlogged"), "false");
    // Emptying water into air makes a source; stone refuses.
    let air = w.b().air();
    w.put(at, air);
    assert!(empty(&mut w, content, sound, false));
    assert_eq!(w.name(at), "water[level=0]");
    let stone = w.id("stone", &[]);
    w.put(at, stone);
    assert!(!empty(&mut w, content, sound, false));
    // Water fills a waterloggable slab instead of replacing it.
    let dry = w.id("oak_slab", &[]);
    w.put(at, dry);
    assert!(empty(&mut w, content, sound, false));
    assert_eq!(w.prop(at, "waterlogged"), "true");
    // Powder snow only goes into empty space.
    let air = w.b().air();
    w.put(at, air);
    assert!(empty(
        &mut w,
        BucketContent::Powder,
        "minecraft:item.bucket.empty_powder_snow",
        false
    ));
    assert_eq!(w.name(at), "powder_snow[]");
}

#[test]
#[ignore = "daily"]
fn a_bucket_replaces_a_bubble_column_and_breaks_a_flower() {
    let mut w = world!();
    let at = BlockPos::new(0, 10, 0);
    let sound = "minecraft:item.bucket.empty";
    let water = BucketContent::Fluid(crate::fluid::FluidKind::Water);
    let pour = |w: &mut World| {
        w.f.behaviours.bucket_empty(
            &mut w.level,
            &mut w.ticks,
            at,
            None,
            water,
            sound,
            false,
            false,
        )
    };
    let broke = |w: &World| {
        w.level.events.iter().any(|e| {
            matches!(
                e,
                LevelEvent::GameEvent {
                    event: "minecraft:block_destroy",
                    ..
                } | LevelEvent::LevelEvent { id: 2001, .. }
            )
        })
    };
    // `BlockState.liquid()` is true: the column is replaced, not broken.
    w.put(at, w.id("bubble_column", &[("drag", "true")]));
    w.level.events.clear();
    assert_eq!(pour(&mut w), Some(at));
    assert_eq!(w.name(at), "water[level=0]");
    assert!(!broke(&w), "a bubble column is liquid()");
    // A replaceable plant is not `liquid()`: the bucket breaks it first.
    w.put(at, w.id("dandelion", &[]));
    w.level.events.clear();
    assert_eq!(pour(&mut w), Some(at));
    assert_eq!(w.name(at), "water[level=0]");
    assert!(broke(&w), "a flower is broken before the water goes in");
}

#[test]
#[ignore = "daily"]
fn clicked_bucket_pours_beside_a_refusing_block() {
    let mut w = world!();
    let at = BlockPos::new(0, 10, 0);
    let above = BlockPos::new(0, 11, 0);
    let sound = "minecraft:item.bucket.empty";
    let content = BucketContent::Fluid(crate::fluid::FluidKind::Water);
    let air = w.b().air();
    let click = |w: &mut World, sneaking: bool| {
        w.f.behaviours.bucket_empty(
            &mut w.level,
            &mut w.ticks,
            at,
            Some(above),
            content,
            sound,
            sneaking,
            false,
        )
    };
    // Sneak-clicking a slab pours beside it, where Shift no longer counts.
    let slab = w.id("oak_slab", &[]);
    w.put(at, slab);
    assert_eq!(click(&mut w, true), Some(above));
    assert_eq!(w.prop(at, "waterlogged"), "false");
    assert_eq!(w.name(above), "water[level=0]");
    // A double slab holds no water: the click fills the block beside it.
    w.put(above, air);
    let double = w.id("oak_slab", &[("type", "double")]);
    w.put(at, double);
    assert_eq!(click(&mut w, false), Some(above));
    assert_eq!(w.prop(at, "type"), "double");
    assert_eq!(w.name(above), "water[level=0]");
    // Both refusing empties nothing.
    let stone = w.id("stone", &[]);
    w.put(above, stone);
    assert_eq!(click(&mut w, false), None);
    assert_eq!(w.prop(at, "type"), "double");
    assert_eq!(w.get(above), stone);
}

#[test]
#[ignore = "daily"]
fn creaking_heart_follows_its_logs_and_the_night() {
    let mut w = world!();
    let heart_at = BlockPos::new(0, 10, 0);
    let log = |w: &World, axis: &str| w.id("pale_oak_log", &[("axis", axis)]);
    let heart = w.id(
        "creaking_heart",
        &[("axis", "y"), ("creaking_heart_state", "uprooted")],
    );
    let (below, above) = (BlockPos::new(0, 9, 0), BlockPos::new(0, 11, 0));
    w.put(heart_at, heart);
    w.put(below, log(&w, "y"));
    // A log along another axis does not count.
    w.put(above, log(&w, "x"));
    assert!(
        !w.b()
            .creaking_heart_has_logs(&mut w.level, &mut w.ticks, heart_at, heart)
    );
    // Day: a log update wakes the uprooted heart to dormant.
    let up = log(&w, "y");
    w.set(above, up);
    for _ in 0..3 {
        w.tick();
    }
    assert_eq!(w.prop(heart_at, "creaking_heart_state"), "dormant");
    // Night: the same trunk wakes a fresh heart up.
    w.level.day_time = 14000;
    w.put(heart_at, heart);
    w.put(above, w.b().air());
    w.set(above, up);
    for _ in 0..3 {
        w.tick();
    }
    assert_eq!(w.prop(heart_at, "creaking_heart_state"), "awake");
    // Placed without logs it stays uprooted.
    w.put(above, w.b().air());
    w.put(heart_at, heart);
    let air = w.b().air();
    w.set(above, air);
    for _ in 0..3 {
        w.tick();
    }
    assert_eq!(w.prop(heart_at, "creaking_heart_state"), "uprooted");
}

#[test]
#[ignore = "daily"]
fn creaking_heart_wakes_on_the_sampled_attribute_not_the_day_window() {
    let mut w = world!();
    let heart_at = BlockPos::new(0, 10, 0);
    let uprooted = w.id(
        "creaking_heart",
        &[("axis", "y"), ("creaking_heart_state", "uprooted")],
    );
    let log = w.id("pale_oak_log", &[("axis", "y")]);
    let (below, above) = (BlockPos::new(0, 9, 0), BlockPos::new(0, 11, 0));
    w.put(below, log);
    // Daytime, outside the built-in night window (dormant there): the sampled
    // attribute is on, so the heart wakes.
    w.level.day_time = 1000;
    w.level.creaking_active = Some(true);
    w.put(heart_at, uprooted);
    w.set(above, log);
    for _ in 0..3 {
        w.tick();
    }
    assert_eq!(w.prop(heart_at, "creaking_heart_state"), "awake");
    // Night, inside the built-in window (awake there): the sampled attribute
    // is off, so a fresh heart goes dormant.
    w.level.day_time = 14000;
    w.level.creaking_active = Some(false);
    w.put(heart_at, uprooted);
    w.put(above, w.b().air());
    w.set(above, log);
    for _ in 0..3 {
        w.tick();
    }
    assert_eq!(w.prop(heart_at, "creaking_heart_state"), "dormant");
}

#[test]
#[ignore = "daily"]
fn composter_fill_event_has_no_excluded_player() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let composter = w.id("composter", &[("level", "0")]);
    w.put(pos, composter);
    w.level.events.clear();
    w.f.behaviours
        .composter_insert(&mut w.level, &mut w.ticks, pos, 1);
    assert!(w.level.events.iter().any(|event| matches!(
        event,
        LevelEvent::LevelEvent { id: 1500, pos: at, data: 1, source: None } if *at == pos
    )));
}

#[test]
#[ignore = "daily"]
fn composter_extract_posts_the_emptied_state() {
    // `ComposterBlock.extractProduce` (the hand's and the villager's path)
    // posts `gameEvent(BLOCK_CHANGE, pos, Context.of(<the level-0 state>))`,
    // as the hopper's `empty` does: a listener sees the emptied state.
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    w.put(pos, w.id("composter", &[("level", "8")]));
    let empty = w.id("composter", &[("level", "0")]);
    w.level.events.clear();
    w.f.behaviours
        .composter_extract(&mut w.level, &mut w.ticks, pos);
    assert_eq!(w.get(pos), empty);
    assert!(w.level.events.iter().any(|event| matches!(
        event,
        LevelEvent::GameEvent {
            pos: at,
            event: "minecraft:block_change",
            state: Some(state),
            ..
        } if *at == pos && *state == empty
    )));
}

#[test]
#[ignore = "daily"]
fn player_breaks_fire_with_generic_break_event_like_any_block() {
    // 26.4 dropped `BaseFireBlock.playerWillDestroy`, so fire takes the
    // generic 2001 from `Block.playerWillDestroy`, not the 1009 extinguish.
    for name in ["fire", "soul_fire", "white_wool"] {
        let mut w = world!();
        let pos = BlockPos::new(0, 1, 0);
        let support = w.id("soul_soil", &[]);
        w.put(BlockPos::new(0, 0, 0), support);
        let state = w.id(name, &[]);
        w.put(pos, state);
        w.level.events.clear();
        let player = super::LevelEventPlayer(42);
        assert!(w.f.behaviours.player_destroy_block(
            &mut w.level,
            &mut w.ticks,
            pos,
            false,
            true,
            Some(player)
        ));
        assert!(w.level.events.iter().any(|event| matches!(
            event,
            LevelEvent::LevelEvent { id: 2001, pos: at, source, .. }
                if *at == pos && *source == Some(player)
        )));
        assert!(
            !w.level
                .events
                .iter()
                .any(|e| matches!(e,LevelEvent::LevelEvent {id:1009,pos:p,..} if *p==pos)),
            "no extinguish for {name}"
        );
        assert_eq!(w.get(pos), w.b().air());
    }
}

#[test]
#[ignore = "daily"]
fn big_dripleaf_tilts_under_an_entity_standing_on_it() {
    let mut w = world!();
    w.floor(0, 2, "clay");
    let pos = BlockPos::new(0, 1, 0);
    let leaf = w.id("big_dripleaf", &[("facing", "north")]);
    w.put(pos, leaf);
    let stand = |w: &mut World, on_ground: bool, feet: f64| {
        w.f.behaviours
            .entity_on_big_dripleaf(&mut w.level, &mut w.ticks, pos, on_ground, feet, 7);
    };
    // canEntityTilt: in the air, or with its feet at or under 0.6875, nothing.
    stand(&mut w, false, 1.9375);
    stand(&mut w, true, 1.6875);
    assert_eq!(w.prop(pos, "tilt"), "none");
    // Standing on the leaf's top (15/16): UNSTABLE, then PARTIAL and FULL
    // 10 ticks apart, and back to NONE 100 ticks later.
    stand(&mut w, true, 1.9375);
    assert_eq!(w.prop(pos, "tilt"), "unstable");
    for _ in 0..10 {
        w.tick();
    }
    assert_eq!(w.prop(pos, "tilt"), "partial");
    for _ in 0..10 {
        w.tick();
    }
    assert_eq!(w.prop(pos, "tilt"), "full");
    // A tilted leaf doesn't restart under the entity.
    stand(&mut w, true, 1.9375);
    assert_eq!(w.prop(pos, "tilt"), "full");
    for _ in 0..100 {
        w.tick();
    }
    assert_eq!(w.prop(pos, "tilt"), "none");
    // A powered leaf doesn't tilt.
    let power = w.id("redstone_block", &[]);
    w.put(BlockPos::new(1, 1, 0), power);
    stand(&mut w, true, 1.9375);
    assert_eq!(w.prop(pos, "tilt"), "none");
}

/// `allow_big_dripleaf_tilt` is asked only once vanilla's own checks passed, and a refusal
/// leaves the leaf flat: no block change, no sound, no game event and no scheduled tick.
#[test]
#[ignore = "daily"]
fn a_level_can_keep_a_big_dripleaf_flat() {
    let mut w = world!();
    w.floor(0, 2, "clay");
    let pos = BlockPos::new(0, 1, 0);
    let leaf = w.id("big_dripleaf", &[("facing", "north")]);
    w.put(pos, leaf);
    let stand = |w: &mut World, on_ground: bool, feet: f64, entity: u32| {
        w.f.behaviours.entity_on_big_dripleaf(
            &mut w.level,
            &mut w.ticks,
            pos,
            on_ground,
            feet,
            entity,
        );
    };
    let shoot = |w: &mut World, projectile: u32| {
        w.f.behaviours
            .big_dripleaf_projectile_hit(&mut w.level, &mut w.ticks, pos, projectile)
    };
    w.level.light_feet.extend([7, 8]);
    stand(&mut w, false, 1.9375, 7);
    stand(&mut w, true, 1.6875, 7);
    assert!(
        w.level.tilt_asks.borrow().is_empty(),
        "vanilla says no first"
    );
    w.level.events.clear();
    stand(&mut w, true, 1.9375, 7);
    assert!(shoot(&mut w, 8), "still a hit on a leaf");
    assert_eq!(
        *w.level.tilt_asks.borrow(),
        [(pos, "unstable", 7), (pos, "full", 8)]
    );
    assert!(w.level.events.is_empty(), "{:?}", w.level.events);
    for _ in 0..120 {
        w.tick();
        assert_eq!(w.get(pos), leaf, "no tick was scheduled");
    }
    // Another entity on the same leaf is asked for itself.
    stand(&mut w, true, 1.9375, 9);
    assert_eq!(w.prop(pos, "tilt"), "unstable");
    w.put(pos, leaf);
    assert!(shoot(&mut w, 10));
    assert_eq!(w.prop(pos, "tilt"), "full");
}

#[test]
#[ignore = "daily"]
fn using_storage_and_interactable_blocks_succeeds() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let cases: &[(&str, &[(&str, &str)])] = &[
        ("chest", &[("facing", "north"), ("type", "single")]),
        ("trapped_chest", &[("facing", "north"), ("type", "single")]),
        ("barrel", &[("facing", "up")]),
        ("ender_chest", &[("facing", "north")]),
        ("shulker_box", &[("facing", "up")]),
        ("dispenser", &[("facing", "north")]),
        ("dropper", &[("facing", "north")]),
        ("hopper", &[("facing", "down")]),
        ("crafter", &[("orientation", "north_up")]),
        ("furnace", &[("facing", "north")]),
        ("blast_furnace", &[("facing", "north")]),
        ("smoker", &[("facing", "north")]),
        ("brewing_stand", &[]),
        ("beacon", &[]),
        ("decorated_pot", &[]),
        ("jukebox", &[("has_record", "true")]),
    ];
    for &(name, props) in cases {
        w.put(pos, w.id(name, props));
        assert_eq!(
            w.use_block(pos),
            InteractionResult::Success,
            "{name} should succeed (client swing)"
        );
    }
    w.put(pos, w.id("jukebox", &[("has_record", "false")]));
    assert_eq!(
        w.use_block(pos),
        InteractionResult::Pass,
        "an empty jukebox passes"
    );
}

#[test]
#[ignore = "daily"]
fn jukebox_update_shape_syncs_playlist_mode() {
    // `JukeboxBlock.updateShape`: playlist_mode follows the block above.
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let above = BlockPos::new(0, 2, 0);
    let playing = w.id(
        "jukebox",
        &[("has_record", "false"), ("playlist_mode", "true")],
    );
    let plain = w.id(
        "jukebox",
        &[("has_record", "false"), ("playlist_mode", "false")],
    );
    let shape = |w: &mut World<'_>| {
        let neighbour = w.get(above);
        w.b().update_shape(
            &mut w.level,
            &mut w.ticks,
            playing,
            pos,
            Direction::Up,
            above,
            neighbour,
        )
    };
    w.put(pos, playing);
    assert_eq!(shape(&mut w), plain, "no container above: playlist off");
    w.put(
        above,
        w.id("chest", &[("facing", "north"), ("type", "single")]),
    );
    w.level.containers.insert(above);
    assert_eq!(
        shape(&mut w),
        playing,
        "single chest container: playlist on"
    );
    w.put(
        above,
        w.id("chest", &[("facing", "north"), ("type", "left")]),
    );
    assert_eq!(shape(&mut w), plain, "a double chest half: playlist off");
    w.put(
        above,
        w.id("chest", &[("facing", "north"), ("type", "single")]),
    );
    w.level.containers.remove(&above);
    assert_eq!(
        shape(&mut w),
        plain,
        "no container block entity above: playlist off"
    );
    // `JukeboxBlock.neighborChanged`: the same sync, written back in place.
    let air_block = w.b().block(w.id("air", &[]));
    let f = w.f;
    w.put(pos, playing);
    w.put(
        above,
        w.id("chest", &[("facing", "north"), ("type", "single")]),
    );
    w.level.containers.insert(above);
    f.behaviours
        .handle_neighbor_changed(&mut w.level, &mut w.ticks, pos, air_block);
    assert_eq!(w.get(pos), playing, "container above: playlist stays on");
    w.level.containers.remove(&above);
    f.behaviours
        .handle_neighbor_changed(&mut w.level, &mut w.ticks, pos, air_block);
    assert_eq!(w.get(pos), plain, "container gone: playlist off");
    w.put(pos, plain);
    w.level.containers.insert(above);
    f.behaviours
        .handle_neighbor_changed(&mut w.level, &mut w.ticks, pos, air_block);
    assert_eq!(w.get(pos), playing, "container back: playlist on");
}

#[test]
#[ignore = "daily"]
fn open_shulker_box_supports_only_through_its_base_plate() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    for facing in Direction::ALL {
        let prop = match facing {
            Direction::Down => "down",
            Direction::Up => "up",
            Direction::North => "north",
            Direction::South => "south",
            Direction::West => "west",
            Direction::East => "east",
        };
        w.put(pos, w.id("shulker_box", &[("facing", prop)]));
        w.level.shulker_closed.remove(&pos);
        // A shut box, and a box whose block entity the level doesn't keep,
        // both read as a closed full cube.
        {
            let sim = w.b().sim(&mut w.level, &mut w.ticks);
            assert!(
                sim.sturdy(pos, Direction::Up),
                "closed box facing {facing:?}"
            );
            assert!(
                sim.sturdy(pos, Direction::Down),
                "closed box facing {facing:?}"
            );
            assert!(
                sim.can_support_rigid_block(pos),
                "closed box facing {facing:?}"
            );
            assert!(
                sim.can_support_center(pos, Direction::Up),
                "closed box facing {facing:?}"
            );
        }

        w.level.shulker_closed.insert(pos, false);
        let plate = facing.opposite();
        let sim = w.b().sim(&mut w.level, &mut w.ticks);
        assert!(
            sim.sturdy(pos, plate),
            "open box facing {facing:?} keeps its base plate"
        );
        assert!(
            !sim.sturdy(pos, facing),
            "open box facing {facing:?} has no support on its lid side"
        );
        assert_eq!(
            sim.can_support_rigid_block(pos),
            plate == Direction::Up,
            "open box facing {facing:?}"
        );
        assert!(
            sim.can_support_center(pos, plate),
            "open box facing {facing:?} base plate"
        );
        assert!(
            !sim.can_support_center(pos, facing),
            "open box facing {facing:?} lid side"
        );
    }
}

#[test]
#[ignore = "daily"]
fn a_shulker_box_stops_conducting_redstone_when_its_lid_moves() {
    let mut w = world!();
    let box_pos = BlockPos::new(0, 1, 0);
    let stone_pos = BlockPos::new(2, 1, 0);
    w.put(box_pos, w.id("shulker_box", &[("facing", "up")]));
    w.put(stone_pos, w.id("stone", &[]));
    w.level.shulker_closed.remove(&box_pos);
    let box_state = w.get(box_pos);
    let stone_state = w.get(stone_pos);
    {
        let sim = w.b().sim(&mut w.level, &mut w.ticks);
        assert!(
            sim.is_redstone_conductor(box_state, box_pos),
            "a closed box is a full cube"
        );
        assert!(
            sim.is_redstone_conductor(stone_state, stone_pos),
            "a full block still conducts"
        );
    }
    w.level.shulker_closed.insert(box_pos, false);
    for (progress, conducts) in [(0.0, true), (0.1, false), (1.0, false)] {
        w.level.shulker_progress.insert(box_pos, progress);
        let sim = w.b().sim(&mut w.level, &mut w.ticks);
        assert_eq!(
            sim.is_redstone_conductor(box_state, box_pos),
            conducts,
            "shulker lid progress {progress}"
        );
        assert!(sim.is_redstone_conductor(stone_state, stone_pos));
    }
}

#[test]
#[ignore = "daily"]
fn torch_survives_on_a_box_opening_down_but_not_on_an_open_lid() {
    let mut w = world!();
    let box_pos = BlockPos::new(0, 1, 0);
    let torch_pos = BlockPos::new(0, 2, 0);
    w.put(torch_pos, w.id("torch", &[]));
    let torch = w.get(torch_pos);
    // Facing up, the lid is the top face: open, the torch above loses support.
    w.put(box_pos, w.id("shulker_box", &[("facing", "up")]));
    assert!(
        w.b()
            .sim(&mut w.level, &mut w.ticks)
            .can_survive(torch, torch_pos),
        "a torch stands on a closed box"
    );
    w.level.shulker_closed.insert(box_pos, false);
    assert!(
        !w.b()
            .sim(&mut w.level, &mut w.ticks)
            .can_survive(torch, torch_pos),
        "an open lid doesn't hold a torch"
    );
    // Facing down, the base plate is the top face, so the torch stands.
    w.put(box_pos, w.id("shulker_box", &[("facing", "down")]));
    assert!(
        w.b()
            .sim(&mut w.level, &mut w.ticks)
            .can_survive(torch, torch_pos),
        "the base plate of a box opening down still holds a torch"
    );
}

#[test]
#[ignore = "daily"]
fn destroying_a_no_loot_block_still_reports_drop_resources() {
    let mut w = world!();
    let head_pos = BlockPos::new(0, 5, 0);
    let head = w.id("piston_head", &[("facing", "north")]);
    assert!(
        w.b().data(head).no_loot,
        "piston_head is built with noLootTable"
    );
    let stone = w.id("stone", &[]);
    assert!(!w.b().data(stone).no_loot, "stone has a loot table");
    w.put(head_pos, head);
    w.level.events.clear();
    assert!(
        w.f.behaviours
            .destroy_block(&mut w.level, &mut w.ticks, head_pos, true)
    );
    assert_eq!(w.get(head_pos), w.b().air());
    assert!(
        w.level
            .events
            .iter()
            .any(|e| matches!(e, LevelEvent::DropResources { pos, state } if *pos == head_pos && *state == head)),
        "the drop event still reaches listeners for a no-loot block"
    );
}

#[test]
#[ignore = "daily"]
fn creative_breaking_piston_head_does_not_drop_piston() {
    for (piston_name, head_type) in [("piston", "normal"), ("sticky_piston", "sticky")] {
        let mut w = world!();
        let base_pos = BlockPos::new(0, 1, 0);
        let head_pos = BlockPos::new(1, 1, 0);
        let base = w.id(piston_name, &[("extended", "true"), ("facing", "east")]);
        let head = w.id(
            "piston_head",
            &[("type", head_type), ("facing", "east"), ("short", "false")],
        );
        w.put(base_pos, base);
        w.put(head_pos, head);
        w.level.events.clear();

        // Breaking the head in creative mode. Destroying the base first makes the
        // head's shape update remove it, so its own removeBlock finds air.
        w.f.behaviours
            .player_destroy_block(&mut w.level, &mut w.ticks, head_pos, true, true, None);

        // Both head and base must be removed:
        assert_eq!(w.get(head_pos), w.b().air(), "head should become air");
        assert_eq!(w.get(base_pos), w.b().air(), "base should become air");

        // Must NOT drop the base: the head's own removal (its shape update) drops
        // its empty loot, as vanilla's updateOrDestroy does.
        assert!(
            !w.level
                .events
                .iter()
                .any(|e| matches!(e, LevelEvent::DropResources { pos, .. } if *pos == base_pos)),
            "creative mode breaking {head_type} piston head must not drop the base piston"
        );
    }
}

#[test]
#[ignore = "daily"]
fn survival_breaking_piston_head_drops_piston() {
    for (piston_name, head_type) in [("piston", "normal"), ("sticky_piston", "sticky")] {
        let mut w = world!();
        let base_pos = BlockPos::new(0, 1, 0);
        let head_pos = BlockPos::new(1, 1, 0);
        let base = w.id(piston_name, &[("extended", "true"), ("facing", "east")]);
        let head = w.id(
            "piston_head",
            &[("type", head_type), ("facing", "east"), ("short", "false")],
        );
        w.put(base_pos, base);
        w.put(head_pos, head);
        w.level.events.clear();

        // Breaking the head in survival mode:
        assert!(
            w.f.behaviours.player_destroy_block(
                &mut w.level,
                &mut w.ticks,
                head_pos,
                false,
                true,
                None
            ),
            "head should be destroyed"
        );

        // Both head and base must be removed:
        assert_eq!(w.get(head_pos), w.b().air(), "head should become air");
        assert_eq!(w.get(base_pos), w.b().air(), "base should become air");

        // Must drop the base piston at base_pos:
        assert!(
            w.level
                .events
                .iter()
                .any(|e| matches!(e, LevelEvent::DropResources { pos, .. } if *pos == base_pos)),
            "survival mode breaking {head_type} piston head must drop base piston"
        );
    }
}

/// A lever on the back of a piston stays through extend and retract.
#[test]
#[ignore = "daily"]
fn lever_on_piston_back_survives_extend_and_retract() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    for kind in ["piston", "sticky_piston"] {
        let piston = w.id(kind, &[("facing", "east")]);
        let lever = w.id("lever", &[("face", "wall"), ("facing", "west")]);
        w.set(BlockPos::new(0, 1, 0), piston);
        w.set(BlockPos::new(-1, 1, 0), lever);
        let on = w.b().table.set_bool(lever, w.b().props.powered, true);
        w.set(BlockPos::new(-1, 1, 0), on);
        for _ in 0..4 {
            w.full_tick();
        }
        assert_eq!(w.prop(BlockPos::new(0, 1, 0), "extended"), "true", "{kind}");
        assert_eq!(
            w.name(BlockPos::new(-1, 1, 0)),
            "lever[face=wall,facing=west,powered=true]",
            "{kind}"
        );
        w.set(BlockPos::new(-1, 1, 0), lever);
        for _ in 0..4 {
            w.full_tick();
        }
        assert_eq!(
            w.prop(BlockPos::new(0, 1, 0), "extended"),
            "false",
            "{kind}"
        );
        assert_eq!(
            w.name(BlockPos::new(-1, 1, 0)),
            "lever[face=wall,facing=west,powered=false]",
            "{kind}"
        );
    }
}

#[test]
#[ignore = "daily"]
fn dust_on_a_downward_piston_survives_extend_and_retract() {
    // PistonBaseBlock.triggerEvent writes the retracting base as a
    // `moving_piston` and still updates the neighbours around it, so the wire
    // above the base is asked whether it can survive. Vanilla reads that block
    // through its block entity, whose collision shape holds the extended base;
    // the exported support facts see no block entity and call every face
    // unsupported, which broke the dust (#4728).
    let mut w = world!();
    w.floor(0, 10, "stone");
    let piston = w.id("piston", &[("facing", "down")]);
    let power = w.id("redstone_block", &[]);
    let wire = w.id("redstone_wire", &[]);
    let air = w.b().air();
    let base = BlockPos::new(0, 3, 0);
    let dust = BlockPos::new(0, 4, 0);
    w.set(base, piston);
    w.set(dust, wire);
    w.set(BlockPos::new(1, 3, 0), power);
    for _ in 0..4 {
        w.full_tick();
    }
    assert_eq!(w.prop(base, "extended"), "true");
    assert!(
        w.name(BlockPos::new(0, 2, 0)).starts_with("piston_head"),
        "the piston pushed its head down"
    );
    assert!(
        w.name(dust).starts_with("redstone_wire"),
        "the dust stays on the extended piston, got {}",
        w.name(dust)
    );
    w.set(BlockPos::new(1, 3, 0), air);
    for _ in 0..4 {
        w.full_tick();
    }
    assert_eq!(w.prop(base, "extended"), "false");
    assert!(
        w.name(dust).starts_with("redstone_wire"),
        "the dust stays through the retract, got {}",
        w.name(dust)
    );
}

#[test]
#[ignore = "daily"]
fn wire_uses_the_positioned_face_of_an_open_shulker_beside_it() {
    // `RedstoneWireBlock.getConnectionState` asks the positioned neighbour
    // whether the face toward the wire is sturdy, not its exported facts:
    // an open shulker box's facts are a closed full cube, but only its base
    // plate supports. Facing down, the plate is its top face, which holds
    // the wire above it, while its west face is the open lid side.
    let mut w = world!();
    let wire_pos = BlockPos::new(0, 3, 0);
    let relative = BlockPos::new(1, 3, 0);
    let wire = w.id("redstone_wire", &[]);
    w.put(wire_pos, wire);
    w.put(BlockPos::new(1, 4, 0), wire);
    w.put(BlockPos::new(1, 2, 0), w.id("stone", &[]));
    let east = |w: &mut World<'_>| {
        let connected =
            w.f.behaviours
                .sim(&mut w.level, &mut w.ticks)
                .wire_connection_state(wire, wire_pos);
        w.f.registry.state(connected).unwrap().properties["east"].clone()
    };
    w.put(relative, w.id("shulker_box", &[("facing", "down")]));
    w.level.shulker_closed.insert(relative, false);
    assert_eq!(east(&mut w), "side", "open box: the lid side is not sturdy");
    w.level.shulker_closed.remove(&relative);
    assert_eq!(east(&mut w), "up", "a shut box is a full cube");
    w.put(relative, w.id("stone", &[]));
    assert_eq!(east(&mut w), "up", "a plain neighbour is unchanged");
}

#[test]
#[ignore = "daily"]
fn wire_down_shape_update_reads_the_given_neighbour_state() {
    // VanillaBlockUpdateOracle mode "shape" on redstone_wire, direction down:
    // the neighbour state supplied with the queued update decides whether the
    // wire survives, even when it differs from the live block below. The
    // expectation is the vanilla oracle's `shape 6727` (kept) / `shape 0`
    // (air) output.
    let mut w = world!();
    let origin = BlockPos::new(0, 3, 0);
    let below = origin.offset(0, -1, 0);
    let wire = w.id("redstone_wire", &[]);
    let stone = w.id("stone", &[]);
    let hopper = w.id("hopper", &[("facing", "down")]);
    let air = w.b().air();
    w.put(origin, wire);
    let shape = |w: &mut World<'_>, neighbour| {
        w.f.behaviours.update_shape(
            &mut w.level,
            &mut w.ticks,
            wire,
            origin,
            Direction::Down,
            below,
            neighbour,
        )
    };
    assert_eq!(shape(&mut w, stone), wire, "queued stone support");
    assert_eq!(shape(&mut w, hopper), wire, "queued hopper support");
    assert_eq!(shape(&mut w, air), air, "queued air support");
    w.put(below, hopper);
    assert_eq!(
        shape(&mut w, stone),
        wire,
        "queued stone wins over live hopper"
    );
    assert_eq!(shape(&mut w, air), air, "queued air wins over live hopper");
}

#[test]
#[ignore = "daily"]
fn wire_climbs_beside_a_finishing_piston_base() {
    // A retracting base is a `moving_piston` until it lands; a wire beside
    // it asks the positioned block, whose shape while retracting is the
    // extended base (no full top face here), and once progress reaches 1.0
    // the finished base supports like the retracted full cube it is about
    // to place. An extending head at 1.0 likewise sits in its cell, its
    // front plate face full where the raw `moving_piston` facts say none.
    let mut w = world!();
    let relative = BlockPos::new(1, 3, 0);
    let west_wire = BlockPos::new(0, 3, 0);
    let east_wire = BlockPos::new(2, 3, 0);
    let wire = w.id("redstone_wire", &[]);
    let moving = w.id("moving_piston", &[("facing", "east"), ("type", "normal")]);
    for pos in [west_wire, east_wire, BlockPos::new(1, 4, 0)] {
        w.put(pos, wire);
    }
    w.put(BlockPos::new(1, 2, 0), w.id("stone", &[]));
    w.put(relative, moving);
    let side = |w: &mut World<'_>, pos: BlockPos, direction: &str| {
        let connected =
            w.f.behaviours
                .sim(&mut w.level, &mut w.ticks)
                .wire_connection_state(wire, pos);
        w.f.registry.state(connected).unwrap().properties[direction].clone()
    };
    let base = w.id("piston", &[("facing", "east"), ("extended", "false")]);
    for (progress, expected) in [(0.5, "none"), (1.0, "up")] {
        w.ticks.add_moving_piston(
            relative,
            super::pistons::MovingPiston {
                moved_state: base,
                direction: Direction::East,
                extending: false,
                source: true,
                progress,
                progress_o: 0.0,
                last_ticked: 0,
                death_ticks: 0,
                id: 0,
            },
        );
        assert_eq!(
            side(&mut w, west_wire, "east"),
            expected,
            "west wire at progress {progress}"
        );
        assert_eq!(
            side(&mut w, east_wire, "west"),
            expected,
            "east wire at progress {progress}"
        );
        w.ticks.take_moving_piston(relative);
    }
    let head = w.id(
        "piston_head",
        &[("facing", "east"), ("short", "false"), ("type", "normal")],
    );
    for (progress, sturdy) in [(0.5, false), (1.0, true)] {
        w.ticks.add_moving_piston(
            relative,
            super::pistons::MovingPiston {
                moved_state: head,
                direction: Direction::East,
                extending: true,
                source: true,
                progress,
                progress_o: 0.0,
                last_ticked: 0,
                death_ticks: 0,
                id: 0,
            },
        );
        {
            let sim = w.b().sim(&mut w.level, &mut w.ticks);
            assert_eq!(
                sim.sturdy(relative, Direction::East),
                sturdy,
                "extending head at progress {progress}"
            );
        }
        w.ticks.take_moving_piston(relative);
    }
}

#[test]
#[ignore = "daily"]
fn diodes_on_downward_pistons_survive_retraction() {
    // DiodeBlock.canSurviveOn asks `isFaceSturdy(level, pos, UP, RIGID)` of
    // the block below, both in canSurvive and in updateShape with the
    // neighbour's new state. While the base retracts it is a moving_piston,
    // whose block entity shape holds the extended base: a full top face
    // (#12019).
    for base_kind in ["piston", "sticky_piston"] {
        for diode_kind in ["repeater", "comparator"] {
            let mut w = world!();
            w.floor(0, 10, "stone");
            let base = BlockPos::new(0, 3, 0);
            let pos = BlockPos::new(0, 4, 0);
            let power = BlockPos::new(1, 3, 0);
            let diode = w.id(diode_kind, &[("facing", "south")]);
            w.set(base, w.id(base_kind, &[("facing", "down")]));
            w.set(pos, diode);
            w.set(power, w.id("redstone_block", &[]));
            for _ in 0..4 {
                w.full_tick();
            }
            assert_eq!(w.prop(base, "extended"), "true");
            w.set(power, w.b().air());
            for _ in 0..4 {
                w.full_tick();
                assert_eq!(w.get(pos), diode, "{diode_kind} on {base_kind}");
            }
            assert_eq!(w.prop(base, "extended"), "false");
        }
    }
}

#[path = "cake_tests.rs"]
mod cake_tests;

#[test]
#[ignore = "daily"]
fn water_douses_a_lit_campfire_with_the_extinguish_sound() {
    // CampfireBlock.placeLiquid: a lit campfire that takes water goes out
    // and plays GENERIC_EXTINGUISH_FIRE, `entity.generic.extinguish_fire`.
    let mut w = world!();
    let at = BlockPos::new(0, 10, 0);
    w.put(at, w.id("campfire", &[("lit", "true")]));
    w.level.events.clear();
    let placed = w.f.behaviours.bucket_empty(
        &mut w.level,
        &mut w.ticks,
        at,
        None,
        BucketContent::Fluid(crate::fluid::FluidKind::Water),
        "minecraft:item.bucket.empty",
        false,
        false,
    );
    assert_eq!(placed, Some(at));
    assert_eq!(w.prop(at, "lit"), "false");
    assert_eq!(w.prop(at, "waterlogged"), "true");
    assert!(
        w.level.events.iter().any(|e| matches!(
            e,
            LevelEvent::Sound { sound, .. } if &**sound == "minecraft:entity.generic.extinguish_fire"
        )),
        "the extinguish sound"
    );
    // `douse(null, level, pos, state)` ends with
    // `level.gameEvent(null, GameEvent.BLOCK_CHANGE, pos)`, so a sculk sensor
    // hears the fire go out.
    assert!(
        w.level.events.iter().any(|e| matches!(
            e,
            LevelEvent::GameEvent {
                event: "minecraft:block_change",
                pos,
                ..
            } if *pos == at
        )),
        "the block-change game event"
    );
}

#[test]
#[ignore = "daily"]
fn water_douses_a_lit_candle_with_the_candle_sound() {
    // CandleBlock.placeLiquid: a lit candle that takes water runs
    // `AbstractCandleBlock.extinguish` with the new waterlogged state, which
    // sets it unlit, plays CANDLE_EXTINGUISH and posts BLOCK_CHANGE.
    let mut w = world!();
    let at = BlockPos::new(0, 1, 0);
    w.put(at, w.id("candle", &[("lit", "true")]));
    w.level.events.clear();
    let placed = w.f.behaviours.bucket_empty(
        &mut w.level,
        &mut w.ticks,
        at,
        None,
        BucketContent::Fluid(crate::fluid::FluidKind::Water),
        "minecraft:item.bucket.empty",
        false,
        false,
    );
    assert_eq!(placed, Some(at));
    assert_eq!(w.prop(at, "lit"), "false");
    assert_eq!(w.prop(at, "waterlogged"), "true");
    assert!(
        w.level.events.iter().any(|e| matches!(
            e,
            LevelEvent::Sound { sound, .. } if &**sound == "minecraft:block.candle.extinguish"
        )),
        "the candle extinguish sound"
    );
    assert!(
        w.level.events.iter().any(|e| matches!(
            e,
            LevelEvent::GameEvent {
                event: "minecraft:block_change",
                pos,
                ..
            } if *pos == at
        )),
        "the block-change game event"
    );
    // A candle that is already out (no extinguish) posts no such event.
    w.put(at, w.id("candle", &[("lit", "false")]));
    w.level.events.clear();
    w.f.behaviours.bucket_empty(
        &mut w.level,
        &mut w.ticks,
        at,
        None,
        BucketContent::Fluid(crate::fluid::FluidKind::Water),
        "minecraft:item.bucket.empty",
        false,
        false,
    );
    assert!(!w.level.events.iter().any(|e| matches!(
        e,
        LevelEvent::GameEvent {
            event: "minecraft:block_change",
            ..
        }
    )));
}

#[test]
#[ignore = "daily"]
fn an_empty_hand_snuffs_a_lit_candle() {
    // CandleBlock.useItemOn: an empty hand on a lit candle (`mayBuild`) runs
    // AbstractCandleBlock.extinguish: unlit, the wick smoke, the extinguish
    // sound, the block-change game event, and nothing drops.
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let lit = w.id("candle", &[("lit", "true")]);
    let unlit = w.id("candle", &[("lit", "false")]);
    w.put(pos, lit);
    w.level.events.clear();
    assert_eq!(w.use_empty_hand(pos), InteractionResult::Success);
    assert_eq!(w.get(pos), unlit);
    assert!(
        w.level.events.iter().any(|e| matches!(
            e,
            LevelEvent::Sound { sound, .. } if &**sound == "minecraft:block.candle.extinguish"
        )),
        "the candle extinguish sound"
    );
    assert!(
        w.level.events.iter().any(|e| matches!(
            e,
            LevelEvent::BlockEvent {
                kind: "candle_smoke",
                ..
            }
        )),
        "the wick smoke"
    );
    assert!(
        w.level.events.iter().any(|e| matches!(
            e,
            LevelEvent::GameEvent {
                event: "minecraft:block_change",
                ..
            }
        )),
        "the block-change game event"
    );
    assert!(
        !w.level
            .events
            .iter()
            .any(|e| matches!(e, LevelEvent::DropResources { .. })),
        "snuffing drops nothing"
    );
    // A held item, or a candle that is already out, leaves it alone.
    w.put(pos, lit);
    assert_eq!(w.use_item(pos, "minecraft:stick"), InteractionResult::Pass);
    assert_eq!(w.get(pos), lit);
    w.put(pos, unlit);
    assert_eq!(w.use_empty_hand(pos), InteractionResult::Pass);
}

#[test]
#[ignore = "daily"]
fn an_empty_hand_on_a_lit_candle_cake_eats_it_or_snuffs_its_candle() {
    // CandleCakeBlock.useWithoutItem below the candle eats the cake body
    // (CakeBlock.eat on a plain cake), so one bite is gone and the candle with
    // it; on the candle above half a block, CandleCakeBlock.useItemOn snuffs it
    // (`candleHit`) and the cake stays; flint and steel passes, so the cake is
    // not eaten.
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let lit = w.id("candle_cake", &[("lit", "true")]);
    w.put(pos, lit);
    assert_eq!(w.use_empty_hand(pos), InteractionResult::Success);
    assert_eq!(w.get(pos), w.id("cake", &[("bites", "1")]));
    w.put(pos, lit);
    w.level.events.clear();
    assert_eq!(w.use_empty_hand_at(pos, 0.75), InteractionResult::Success);
    assert_eq!(w.get(pos), w.id("candle_cake", &[("lit", "false")]));
    assert!(
        w.level.events.iter().any(|e| matches!(
            e,
            LevelEvent::Sound { sound, .. } if &**sound == "minecraft:block.candle.extinguish"
        )),
        "the candle extinguish sound"
    );
    w.put(pos, lit);
    assert_eq!(
        w.use_item(pos, "minecraft:flint_and_steel"),
        InteractionResult::Pass
    );
    assert_eq!(w.get(pos), lit);
}

#[test]
#[ignore = "daily"]
fn flowers_and_saplings_can_be_placed_in_flower_pots() {
    // FlowerPotBlock.useItemOn: placing a plant in an empty pot pots it.
    // Clicking a potted plant with another plant CONSUMEs without change.
    // Clicking a potted plant with an empty hand takes the plant out (useWithoutItem).
    // Clicking an empty pot with empty hand or non-plant item CONSUMEs.
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let empty_pot = w.id("flower_pot", &[]);
    for (item, potted_block) in [
        ("minecraft:poppy", "potted_poppy"),
        ("minecraft:dandelion", "potted_dandelion"),
        ("minecraft:oak_sapling", "potted_oak_sapling"),
        ("minecraft:cactus", "potted_cactus"),
        ("minecraft:red_mushroom", "potted_red_mushroom"),
        ("minecraft:fern", "potted_fern"),
    ] {
        w.put(pos, empty_pot);
        assert_eq!(w.use_item(pos, item), InteractionResult::Success);
        assert_eq!(w.get(pos), w.id(potted_block, &[]));

        // Right-clicking a potted plant with another flower does nothing (CONSUME).
        assert_eq!(
            w.use_item(pos, "minecraft:poppy"),
            InteractionResult::Consume
        );
        assert_eq!(w.get(pos), w.id(potted_block, &[]));

        // Right-clicking a potted plant with empty hand extracts the plant.
        assert_eq!(w.use_block(pos), InteractionResult::Success);
        assert_eq!(w.get(pos), empty_pot);
    }

    // Right-clicking an empty flower pot with an empty hand does nothing (CONSUME, no swing).
    w.put(pos, empty_pot);
    let empty_click = w.use_block(pos);
    assert_eq!(empty_click, InteractionResult::Consume);
    assert!(empty_click.consumes_action());
    assert!(!empty_click.should_swing());
    assert_eq!(w.get(pos), empty_pot);

    // Right-clicking an empty flower pot with a non-plant item does nothing (CONSUME, no swing).
    let non_plant_click = w.use_item(pos, "minecraft:stone");
    assert_eq!(non_plant_click, InteractionResult::Consume);
    assert!(non_plant_click.consumes_action());
    assert!(!non_plant_click.should_swing());
    assert_eq!(w.get(pos), empty_pot);
}

#[test]
#[ignore = "daily"]
fn update_shape_hook_can_answer_for_the_block() {
    struct Shaper {
        inner: TestLevel,
        b: &'static Behaviours,
        fence: BlockId,
        /// The state the hook answers for a fence, if any.
        answer: Option<BlockStateId>,
        seen: RefCell<Vec<(BlockPos, Direction)>>,
        /// The `state` each call was given.
        states: RefCell<Vec<BlockStateId>>,
    }
    impl crate::level::BlockEntityNeighbors for Shaper {}
    impl LevelAccess for Shaper {
        forward_level_access!();
        fn emit(&mut self, event: LevelEvent) {
            self.inner.emit(event);
        }
        fn before_update_shape(
            &self,
            ticks: &mut Ticks,
            pos: BlockPos,
            state: BlockStateId,
            direction: Direction,
            neighbour_pos: BlockPos,
            neighbour: BlockStateId,
            new: &mut Option<BlockStateId>,
        ) {
            // A piston landing a block asks before the block is in the world.
            assert_eq!(self.block_state(neighbour_pos), neighbour);
            self.seen.borrow_mut().push((pos, direction));
            self.states.borrow_mut().push(state);
            if let Some(answer) = self.answer
                && self.b.block(state) == self.fence
            {
                *new = Some(answer);
                let time = self.game_time();
                ticks.schedule_block(time, pos, self.fence, 2, TickPriority::Normal);
            }
        }
    }
    let f = fixture();
    let b = &f.behaviours;
    let fence = f.registry.default_state("minecraft:oak_fence").unwrap();
    let with = |key: &str| {
        let mut s = f.registry.state(fence).unwrap().clone();
        s.properties.insert(key.into(), "true".into());
        f.registry.resolve(&s).unwrap()
    };
    let stone = f.registry.default_state("minecraft:stone").unwrap();
    let mut level = Shaper {
        inner: TestLevel::new(b),
        b,
        fence: b.block(fence),
        answer: Some(with("west")),
        seen: RefCell::new(Vec::new()),
        states: RefCell::new(Vec::new()),
    };
    let mut ticks = Ticks::new(0);
    ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
    let pos = BlockPos::new(1, 1, 1);
    level.set_raw(pos, fence);
    // Stone placed east of the fence: the hook's state, not the fence's own,
    // and the tick the hook scheduled.
    b.set_block(
        &mut level,
        &mut ticks,
        BlockPos::new(2, 1, 1),
        stone,
        flags::UPDATE_ALL,
    );
    assert!(level.seen.borrow().contains(&(pos, Direction::East)));
    assert_eq!(level.block_state(pos), with("west"));
    assert!(ticks.has_block_tick(pos, b.block(fence)));
    // Fitted to all its neighbours (as post-processing or a piston does), the
    // fence is asked once per direction.
    level.seen.borrow_mut().clear();
    assert_eq!(
        b.update_from_neighbour_shapes(&mut level, &mut ticks, pos, with("west")),
        with("west")
    );
    assert_eq!(level.seen.borrow().len(), 6);
    // Fitted into an empty spot (a piston landing it), every call still got
    // the incoming state first, not the air at `pos`.
    level.seen.borrow_mut().clear();
    level.states.borrow_mut().clear();
    level.set_raw(pos, b.air());
    assert_eq!(
        b.update_from_neighbour_shapes(&mut level, &mut ticks, pos, fence),
        with("west")
    );
    assert_eq!(level.seen.borrow().len(), 6);
    assert_eq!(level.states.borrow()[0], fence);
    // A made-up id is ignored, not trusted.
    level.answer = Some(BlockStateId(u32::MAX));
    level.set_raw(pos, fence);
    b.set_block(
        &mut level,
        &mut ticks,
        BlockPos::new(2, 1, 1),
        stone,
        flags::UPDATE_ALL,
    );
    assert_ne!(level.block_state(pos), BlockStateId(u32::MAX));
    level.answer = Some(with("west"));
    // Without an answer the fence connects as vanilla's does.
    level.answer = None;
    level.set_raw(pos, fence);
    b.set_block(
        &mut level,
        &mut ticks,
        BlockPos::new(1, 1, 2),
        stone,
        flags::UPDATE_ALL,
    );
    assert_eq!(level.block_state(pos), with("south"));
    // Air breaks the fence, with its drops.
    level.answer = Some(b.air());
    level.set_raw(pos, fence);
    b.set_block(
        &mut level,
        &mut ticks,
        BlockPos::new(1, 1, 0),
        stone,
        flags::UPDATE_ALL,
    );
    assert_eq!(level.block_state(pos), b.air());
    assert!(level.inner.events.iter().any(
        |e| matches!(e, LevelEvent::DropResources { pos: p, state } if *p == pos && *state == fence)
    ));
}

#[test]
#[ignore = "daily"]
fn the_level_chooses_the_state_a_block_is_placed_in() {
    use crate::fluid::{FluidKind, FluidState};
    use horizon_core::geometry::Vec3;

    /// What one call of the hook was asked.
    struct Asked {
        state: BlockStateId,
        pos: BlockPos,
        clicked: BlockPos,
        face: Direction,
        item: String,
        sneaking: bool,
        source: PlacementSource,
        replace_clicked: bool,
        fluid: FluidState,
    }
    struct Placer {
        inner: TestLevel,
        b: &'static Behaviours,
        /// The block the hook answers for.
        block: BlockId,
        /// What it answers for that block.
        answer: Option<Option<BlockStateId>>,
        source: Option<PlacementSource>,
        asked: RefCell<Vec<Asked>>,
    }
    impl crate::level::BlockEntityNeighbors for Placer {}
    impl LevelAccess for Placer {
        forward_level_access!();
        fn emit(&mut self, event: LevelEvent) {
            self.inner.emit(event);
        }
        fn placement_source(&self, _: &PlacementContext) -> Option<PlacementSource> {
            self.source
        }
        fn before_state_for_placement(
            &self,
            _ticks: &Ticks,
            state: BlockStateId,
            context: &PlacementContext,
            fluid: FluidState,
            answer: &mut Option<Option<BlockStateId>>,
        ) {
            self.asked.borrow_mut().push(Asked {
                state,
                pos: context.pos,
                clicked: context.hit_pos,
                face: context.face,
                item: context.item.clone(),
                sneaking: context.sneaking(),
                source: context.source,
                replace_clicked: context.replace_clicked,
                fluid,
            });
            if self.b.block(state) == self.block {
                *answer = self.answer;
            }
        }
    }
    /// One call of the hook, as owned values (the level is mutable again after).
    fn asked(
        level: &Placer,
    ) -> (
        BlockStateId,
        BlockPos,
        BlockPos,
        Direction,
        String,
        bool,
        bool,
        FluidState,
    ) {
        let asked = level.asked.borrow();
        let first = &asked[0];
        (
            first.state,
            first.pos,
            first.clicked,
            first.face,
            first.item.clone(),
            first.sneaking,
            first.replace_clicked,
            first.fluid,
        )
    }
    let f = fixture();
    let b = &f.behaviours;
    let stone = f.registry.default_state("minecraft:stone").unwrap();
    let furnace = f.registry.default_state("minecraft:furnace").unwrap();
    let furnace_block = b.block(furnace);
    // The same block facing another way: what a mod block's hook answers.
    let facing = |direction: &str| {
        let mut s = f.registry.state(furnace).unwrap().clone();
        s.properties.insert("facing".into(), direction.into());
        f.registry.resolve(&s).unwrap()
    };
    let mut level = Placer {
        inner: TestLevel::new(b),
        b,
        block: furnace_block,
        answer: Some(Some(facing("east"))),
        source: None,
        asked: RefCell::new(Vec::new()),
    };
    let mut ticks = Ticks::new(0);
    ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
    let ground = BlockPos::new(0, 0, 0);
    level.set_raw(ground, stone);
    // Looking south (yaw 0) at the top of the floor, holding a furnace.
    let mut ctx = PlaceContext {
        clicked_pos: ground,
        face: Direction::Up,
        hit: Vec3::new(0.5, 1.0, 0.5),
        inside: false,
        source: PlacementSource::Player {
            yaw: 0.0,
            pitch: 0.0,
            sneaking: false,
        },
        item: "minecraft:furnace".into(),
        can_use_game_master_blocks: false,
    };
    // The hook's state, not the one vanilla's furnace placement computes.
    assert_eq!(
        b.state_for_placement(&mut level, &mut ticks, furnace_block, &ctx),
        Some(facing("east"))
    );
    // It was asked with the block it decides for, where the block would go
    // (above the stone), the block clicked, the face clicked, the item in
    // hand, and the fluid of the position it goes in (none: dry stone).
    let (state, pos, clicked, face, item, sneaking, replace_clicked, fluid) = asked(&level);
    assert_eq!(state, furnace);
    assert_eq!(pos, BlockPos::new(0, 1, 0));
    assert_eq!(clicked, ground);
    assert_eq!(face, Direction::Up);
    assert_eq!(item, "minecraft:furnace");
    assert!(!replace_clicked);
    assert!(!sneaking);
    assert_eq!(fluid, FluidState::EMPTY);
    // Clicking a block that can be replaced: the block goes into it, and the
    // fluid already there (water) reaches the hook, which a waterlogged block
    // reads. Sneaking reaches it too, as `isSecondaryUseActive`.
    level.asked.borrow_mut().clear();
    let water = f.registry.default_state("minecraft:water").unwrap();
    level.set_raw(BlockPos::new(0, 1, 0), water);
    ctx.clicked_pos = BlockPos::new(0, 1, 0);
    ctx.source = PlacementSource::Player {
        yaw: 0.0,
        pitch: 0.0,
        sneaking: true,
    };
    assert_eq!(
        b.state_for_placement(&mut level, &mut ticks, furnace_block, &ctx),
        Some(facing("east"))
    );
    let (_, pos, _, _, _, sneaking, replace_clicked, fluid) = asked(&level);
    assert_eq!(pos, BlockPos::new(0, 1, 0));
    assert!(replace_clicked);
    assert!(sneaking);
    assert_eq!(fluid.kind(), FluidKind::Water);
    // Refused (vanilla's `null` return): there is no state, so the placement
    // fails and the stack is kept.
    level.answer = Some(None);
    assert_eq!(
        b.state_for_placement(&mut level, &mut ticks, furnace_block, &ctx),
        None
    );
    // Without an answer the block's own `getStateForPlacement` runs: a furnace
    // placed with yaw 0 faces north, which is its default state.
    level.answer = None;
    assert_eq!(
        b.state_for_placement(&mut level, &mut ticks, furnace_block, &ctx),
        Some(furnace)
    );
    // And a block the hook does not answer for is unaffected.
    let stairs = b.block(f.registry.default_state("minecraft:oak_stairs").unwrap());
    let vanilla = b.state_for_placement(&mut level, &mut ticks, stairs, &ctx);
    level.answer = Some(Some(facing("west")));
    assert_eq!(
        b.state_for_placement(&mut level, &mut ticks, stairs, &ctx),
        vanilla
    );
    // A dispenser places through the same state computation
    // (`ShulkerBoxDispenseBehavior`'s `DirectionalPlaceContext`): it places
    // the hook's state too, with the dispenser's own view of the click.
    level.answer = Some(Some(facing("east")));
    level.asked.borrow_mut().clear();
    let front = BlockPos::new(3, 1, 1);
    let dispenser = PlaceContext {
        clicked_pos: front,
        face: Direction::East,
        hit: Vec3::new(3.0, 1.0, 1.5),
        inside: false,
        source: PlacementSource::Directional {
            direction: Direction::East,
        },
        item: "minecraft:furnace".into(),
        can_use_game_master_blocks: false,
    };
    assert!(b.directional_can_place(&mut level, &mut ticks, &dispenser));
    let outcome = b.place_block(&mut level, &mut ticks, &dispenser);
    assert_eq!(
        outcome,
        PlaceOutcome::Placed {
            pos: front,
            state: facing("east")
        }
    );
    assert_eq!(level.block_state(front), facing("east"));
    let (state, pos, _, _, item, _, replace_clicked, _) = asked(&level);
    assert_eq!(state, furnace);
    assert_eq!(pos, front);
    assert_eq!(item, "minecraft:furnace");
    assert!(replace_clicked, "the front block is air: it is replaced");
    assert_eq!(
        level.asked.borrow()[0].source,
        PlacementSource::Directional {
            direction: Direction::East
        }
    );
    // A made-up id is not trusted, nor is another block's state: the block
    // places as vanilla's would.
    level.answer = Some(Some(BlockStateId(u32::MAX)));
    assert_eq!(
        b.state_for_placement(&mut level, &mut ticks, furnace_block, &ctx),
        Some(furnace)
    );
    level.answer = Some(Some(b.default_of(stairs)));
    assert_eq!(
        b.state_for_placement(&mut level, &mut ticks, furnace_block, &ctx),
        Some(furnace)
    );

    // A player's item chooses a directional source before target resolution.
    // The stone cannot be replaced: no offset into the water above it, even
    // though that would be a valid player placement.
    level.answer = None;
    level.source = Some(dispenser.source);
    ctx.clicked_pos = ground;
    assert!(!b.block_place_can_place(&mut level, &mut ticks, &ctx));
    assert_eq!(
        b.place_block(&mut level, &mut ticks, &ctx),
        PlaceOutcome::Failed
    );
    assert_eq!(level.block_state(BlockPos::new(0, 1, 0)), water);
    level.asked.borrow_mut().clear();
    assert_eq!(
        b.state_for_placement(&mut level, &mut ticks, furnace_block, &ctx),
        Some(facing("west"))
    );
    assert_eq!(asked(&level).1, ground);
    assert!(!asked(&level).6);
    assert_eq!(level.asked.borrow()[0].source, dispenser.source);

    // Switching the same click back to player rules permits the offset.
    level.source = Some(ctx.source);
    ctx.source = dispenser.source;
    assert!(b.block_place_can_place(&mut level, &mut ticks, &ctx));
    let preview = b.placement_preview(&mut level, &mut ticks, &ctx).unwrap();
    assert_eq!(preview.pos, BlockPos::new(0, 1, 0));
    assert_eq!(preview.state, furnace);

    // SpeleothemBlock needs a player's vertical view even with valid support.
    level.source = None;
    ctx.clicked_pos = preview.pos;
    ctx.item = "minecraft:pointed_dripstone".into();
    assert_eq!(
        b.place_block(&mut level, &mut ticks, &ctx),
        PlaceOutcome::Failed
    );
    assert_eq!(level.block_state(preview.pos), water);
}

/// A dry run writes to ticks of its own, but the hooks a mod answers it in read the live ones.
#[test]
#[ignore = "daily"]
fn a_dry_placements_hooks_read_the_live_signals() {
    use crate::fluid::FluidState;
    use horizon_core::geometry::Vec3;

    struct Reader {
        inner: TestLevel,
        comparator: BlockPos,
        /// The comparator output each hook read.
        read: RefCell<Vec<(&'static str, Option<i32>)>>,
    }
    impl Reader {
        fn note(&self, hook: &'static str, ticks: &Ticks) {
            let output = ticks.comparator_outputs.get(&self.comparator).copied();
            self.read.borrow_mut().push((hook, output));
        }
    }
    impl crate::level::BlockEntityNeighbors for Reader {}
    impl LevelAccess for Reader {
        forward_level_access!();
        fn emit(&mut self, event: LevelEvent) {
            self.inner.emit(event);
        }
        fn before_can_be_replaced(
            &self,
            ticks: &Ticks,
            _: BlockPos,
            _: BlockStateId,
            _: &PlacementContext,
            _: &mut Option<bool>,
        ) {
            self.note("can_be_replaced", ticks);
        }
        fn before_state_for_placement(
            &self,
            ticks: &Ticks,
            _: BlockStateId,
            _: &PlacementContext,
            _: FluidState,
            _: &mut Option<Option<BlockStateId>>,
        ) {
            self.note("state_for_placement", ticks);
        }
    }
    let f = fixture();
    let b = &f.behaviours;
    let door = f.registry.default_state("minecraft:oak_door").unwrap();
    let mut level = Reader {
        inner: TestLevel::new(b),
        comparator: BlockPos::new(3, 1, 0),
        read: RefCell::default(),
    };
    let mut live = Ticks::new(0);
    live.comparator_outputs.insert(level.comparator, 9);
    let context = PlacementContext {
        pos: BlockPos::new(0, 1, 0),
        hit_pos: BlockPos::new(0, 0, 0),
        face: Direction::Up,
        hit: Vec3::new(0.5, 1.0, 0.5),
        inside: false,
        source: PlacementSource::Player {
            yaw: 0.0,
            pitch: 0.0,
            sneaking: false,
        },
        item: "minecraft:oak_door".into(),
        replace_clicked: false,
    };
    // A door asks for its own position, and whether its upper half may go above.
    let placed = b.state_for_placement_context(&mut level, &live, b.block(door), &context);
    assert!(placed.is_some());
    assert_eq!(
        *level.read.borrow(),
        [
            ("state_for_placement", Some(9)),
            ("can_be_replaced", Some(9))
        ]
    );
}

#[test]
#[ignore = "daily"]
fn a_placement_is_agreed_to_with_its_second_half_before_anything_is_written() {
    use horizon_core::geometry::Vec3;

    let f = fixture();
    let b = &f.behaviours;
    let stone = f.registry.default_state("minecraft:stone").unwrap();
    let mut level = TestLevel::new(b);
    let mut ticks = Ticks::new(0);
    let floor = BlockPos::new(0, 0, 0);
    b.set_block(&mut level, &mut ticks, floor, stone, 3);
    let ctx = PlaceContext {
        clicked_pos: floor,
        face: Direction::Up,
        hit: Vec3::new(0.5, 1.0, 0.5),
        inside: false,
        source: PlacementSource::Player {
            yaw: 0.0,
            pitch: 0.0,
            sneaking: false,
        },
        item: "minecraft:oak_door".into(),
        can_use_game_master_blocks: false,
    };
    let mut reviewed = b.review_placement(&mut level, &mut ticks, &ctx).unwrap();
    let (lower, upper) = (BlockPos::new(0, 1, 0), BlockPos::new(0, 2, 0));
    assert_eq!(reviewed.plan.pos, lower);
    assert_eq!(reviewed.plan.companion.unwrap().0, upper);

    // Another second half than the reviewed one, or no review at all: nothing is written.
    let companion = reviewed.plan.companion.replace((upper, stone));
    for other in [Some(&reviewed), None] {
        let refused = b.place_block_reviewed(&mut level, &mut ticks, &ctx, other);
        assert_eq!(refused, PlaceOutcome::Failed);
        assert_eq!(level.block_state(lower), b.air());
        assert_eq!(level.block_state(upper), b.air());
    }

    reviewed.plan.companion = companion;
    let placed = b.place_block_reviewed(&mut level, &mut ticks, &ctx, Some(&reviewed));
    assert!(matches!(placed, PlaceOutcome::Placed { pos, .. } if pos == lower));
    assert_ne!(level.block_state(upper), b.air());
}

#[test]
#[ignore = "daily"]
fn a_reviewed_placement_keeps_its_random_choices_and_a_refused_one_schedules_nothing() {
    use horizon_core::geometry::Vec3;

    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let floor = BlockPos::new(0, 0, 0);
    let above = BlockPos::new(0, 1, 0);
    let ctx = |item: &str| PlaceContext {
        clicked_pos: floor,
        face: Direction::Up,
        hit: Vec3::new(0.5, 1.0, 0.5),
        inside: false,
        source: PlacementSource::Player {
            yaw: 0.0,
            pitch: 0.0,
            sneaking: false,
        },
        item: item.into(),
        can_use_game_master_blocks: false,
    };
    let start = |ground: &str| {
        let (mut level, mut ticks) = (TestLevel::new(b), Ticks::new(0));
        // Without its chunk a tick isn't kept.
        ticks
            .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
            .unwrap();
        b.set_block(&mut level, &mut ticks, floor, state(ground), 3);
        (level, ticks)
    };

    // A growing plant's age: the one reviewed, which is the one placed without a review, whatever
    // is drawn in between.
    let vines = ctx("minecraft:twisting_vines");
    let mut ages = std::collections::HashSet::new();
    for seed in 0..20 {
        let (mut plain, mut ticks) = start("minecraft:netherrack");
        *plain.random() = LegacyRandom::new(seed);
        let unreviewed = b.place_block(&mut plain, &mut ticks, &vines);

        let (mut level, mut ticks) = start("minecraft:netherrack");
        *level.random() = LegacyRandom::new(seed);
        let reviewed = b.review_placement(&mut level, &mut ticks, &vines).unwrap();
        assert_eq!(level.random().state(), plain.random().state());
        level.random().next_int_bound(100).unwrap();
        let drawn = level.random().state();
        let placed = b.place_block_reviewed(&mut level, &mut ticks, &vines, Some(&reviewed));
        assert_eq!(placed, unreviewed);
        assert_eq!(level.block_state(above), reviewed.plan.state);
        assert_eq!(level.random().state(), drawn, "the age is drawn once");
        ages.insert(reviewed.plan.state);
    }
    assert!(ages.len() > 5);

    // Dry coral schedules its death when it is placed, not when it is shown or refused.
    let coral = ctx("minecraft:tube_coral_block");
    let block = b.block(state("minecraft:tube_coral_block"));
    let (mut level, mut ticks) = start("minecraft:short_grass");
    let reviewed = b.review_placement(&mut level, &mut ticks, &coral).unwrap();
    assert_eq!(reviewed.plan.pos, floor);
    assert!(!ticks.has_block_tick(floor, block));
    // The grass turned to stone during the review: the coral would now go above it.
    b.set_block(&mut level, &mut ticks, floor, state("minecraft:stone"), 3);
    let refused = b.place_block_reviewed(&mut level, &mut ticks, &coral, Some(&reviewed));
    assert_eq!(refused, PlaceOutcome::Failed);
    assert_eq!(level.block_state(above), b.air());
    assert!(!ticks.has_block_tick(above, block) && !ticks.has_block_tick(floor, block));

    let reviewed = b.review_placement(&mut level, &mut ticks, &coral).unwrap();
    assert!(!ticks.has_block_tick(above, block));
    let placed = b.place_block_reviewed(&mut level, &mut ticks, &coral, Some(&reviewed));
    assert!(matches!(placed, PlaceOutcome::Placed { pos, .. } if pos == above));
    assert!(ticks.has_block_tick(above, block));
}

#[test]
#[ignore = "daily"]
fn survive_hooks_answer_for_the_block() {
    use std::cell::Cell;

    struct Rules {
        inner: TestLevel,
        b: &'static Behaviours,
        /// A plant and the one block it may stand on, by `mayPlaceOn`.
        ground: Option<(BlockId, BlockId)>,
        /// A block and its `canSurvive` answer.
        survive: Option<(BlockId, bool)>,
        asked: Cell<usize>,
    }
    impl crate::level::BlockEntityNeighbors for Rules {}
    impl LevelAccess for Rules {
        forward_level_access!();
        fn emit(&mut self, event: LevelEvent) {
            self.inner.emit(event);
        }
        fn before_can_survive(
            &self,
            _ticks: &Ticks,
            _pos: BlockPos,
            state: BlockStateId,
            survives: &mut Option<bool>,
        ) {
            self.asked.set(self.asked.get() + 1);
            if let Some((block, answer)) = self.survive
                && self.b.block(state) == block
            {
                *survives = Some(answer);
            }
        }
        fn before_may_place_on(
            &self,
            state: BlockStateId,
            ground: BlockStateId,
            _ground_pos: BlockPos,
            may: &mut Option<bool>,
        ) {
            if let Some((plant, on)) = self.ground
                && self.b.block(state) == plant
            {
                *may = Some(self.b.block(ground) == on);
            }
        }
    }
    let f = fixture();
    let b = &f.behaviours;
    let state = |name: &str| f.registry.default_state(name).unwrap();
    let (dandelion, stone, cobblestone) = (
        state("minecraft:dandelion"),
        state("minecraft:stone"),
        state("minecraft:cobblestone"),
    );
    let mut level = Rules {
        inner: TestLevel::new(b),
        b,
        ground: None,
        survive: None,
        asked: Cell::new(0),
    };
    let mut ticks = Ticks::new(0);
    ticks.add_empty_chunk(ChunkPos::new(0, 0)).unwrap();
    let ground = BlockPos::new(1, 1, 1);
    let pos = BlockPos::new(1, 2, 1);
    let place = |level: &mut Rules, ticks: &mut Ticks, item: &str| {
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
            item: item.into(),
            can_use_game_master_blocks: false,
        };
        b.place_block(level, ticks, &ctx)
    };
    level.set_raw(ground, stone);

    // A dandelion doesn't stand on stone in vanilla, so it can't be placed there.
    assert!(!b.can_survive(&mut level, &mut ticks, pos, dandelion));
    assert_eq!(
        place(&mut level, &mut ticks, "minecraft:dandelion"),
        PlaceOutcome::Failed
    );
    // A mod's mayPlaceOn names stone: placed, through the dandelion's own canSurvive.
    level.ground = Some((b.block(dandelion), b.block(stone)));
    assert!(matches!(
        place(&mut level, &mut ticks, "minecraft:dandelion"),
        PlaceOutcome::Placed { pos: p, .. } if p == pos
    ));
    assert_eq!(level.block_state(pos), dandelion);
    // Its ground turns to cobblestone: its shape update asks again and it pops off, with its drops.
    b.set_block(
        &mut level,
        &mut ticks,
        ground,
        cobblestone,
        flags::UPDATE_ALL,
    );
    assert_eq!(level.block_state(pos), b.air());
    assert!(level.inner.events.iter().any(
        |e| matches!(e, LevelEvent::DropResources { pos: p, state } if *p == pos && *state == dandelion)
    ));

    // canSurvive answered for the block itself wins over its own rule, either way.
    level.survive = Some((b.block(dandelion), true));
    assert!(b.can_survive(&mut level, &mut ticks, pos, dandelion));
    level.set_raw(ground, stone);
    level.survive = Some((b.block(stone), false));
    assert_eq!(
        place(&mut level, &mut ticks, "minecraft:stone"),
        PlaceOutcome::Failed
    );
    assert_eq!(level.block_state(pos), b.air());
    // Without an answer the block's own rule runs: stone survives anywhere.
    level.survive = None;
    let asked = level.asked.get();
    assert!(matches!(
        place(&mut level, &mut ticks, "minecraft:stone"),
        PlaceOutcome::Placed { .. }
    ));
    assert!(level.asked.get() > asked);
}

#[test]
#[ignore = "daily"]
fn a_level_can_answer_what_makes_a_campfire_signal() {
    let mut w = world!();
    let (stone, hay) = (w.id("stone", &[]), w.id("hay_block", &[]));
    let ground = BlockPos::new(0, 0, 0);
    let campfire = ground.offset(0, 1, 0);
    let place = |w: &mut World| {
        w.level.blocks.remove(&campfire);
        let ctx = PlaceContext {
            clicked_pos: ground,
            face: Direction::Up,
            hit: horizon_core::geometry::Vec3::new(0.5, 1.0, 0.5),
            inside: false,
            source: PlacementSource::Player {
                yaw: 0.0,
                pitch: 0.0,
                sneaking: false,
            },
            item: "minecraft:campfire".into(),
            can_use_game_master_blocks: false,
        };
        let b = w.b();
        assert!(matches!(
            b.place_block(&mut w.level, &mut w.ticks, &ctx),
            PlaceOutcome::Placed { .. }
        ));
        w.prop(campfire, "signal_fire")
    };
    w.put(ground, stone);
    assert_eq!(place(&mut w), "false");
    w.put(ground, hay);
    assert_eq!(place(&mut w), "true", "vanilla's hay bale");

    // The level makes stone a smoke source and hay not: placed, and as the ground changes.
    w.level.smoke_sources.insert(stone, true);
    w.level.smoke_sources.insert(hay, false);
    assert_eq!(place(&mut w), "false");
    w.set(ground, stone);
    assert_eq!(w.prop(campfire, "signal_fire"), "true");
    w.set(ground, hay);
    assert_eq!(w.prop(campfire, "signal_fire"), "false");
}

/// A powered harp note block at the origin; the sounds and game events its
/// note made.
fn play_note(w: &mut World) -> (Vec<(std::sync::Arc<str>, f32)>, Vec<BlockStateId>, bool) {
    let harp = w.id(
        "note_block",
        &[("instrument", "harp"), ("note", "0"), ("powered", "false")],
    );
    w.put(BlockPos::new(0, 1, 0), harp);
    let power = w.id("redstone_block", &[]);
    w.set(BlockPos::new(1, 1, 0), power);
    w.full_tick();
    let mut sounds = Vec::new();
    let mut particles = Vec::new();
    let mut game_event = false;
    for event in &w.level.events {
        match event {
            LevelEvent::Sound { sound, pitch, .. } if sound.contains("note_block") => {
                sounds.push((sound.clone(), *pitch));
            }
            LevelEvent::BlockEvent {
                state,
                kind: "note_particle",
                ..
            } => particles.push(*state),
            LevelEvent::GameEvent {
                event: "minecraft:note_block_play",
                ..
            } => game_event = true,
            _ => {}
        }
    }
    (sounds, particles, game_event)
}

#[test]
#[ignore = "daily"]
fn note_events_accept_arbitrary_parameters() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let state = w.id("note_block", &[("instrument", "harp"), ("note", "0")]);
    w.put(pos, state);
    for a in [i32::MIN, -1, 0, 2, i32::MAX] {
        for b in [i32::MIN, 0, i32::MAX] {
            w.level.events.clear();
            assert!(
                w.f.behaviours
                    .client_block_event(&mut w.level, &mut w.ticks, pos, a, b)
            );
            assert!(w.level.events.iter().any(|event| matches!(event,
                LevelEvent::Sound { sound, pitch, .. }
                    if sound.as_ref() == "minecraft:block.note_block.harp" && *pitch == 0.5
            )));
            w.level.events.clear();
            w.ticks.queue_block_event(BlockEventData {
                pos,
                block: w.f.behaviours.block(state),
                param_a: a,
                param_b: b,
                note_override: None,
            });
            w.f.behaviours.run_block_events(&mut w.level, &mut w.ticks);
            assert!(w.level.events.iter().any(|event| matches!(event,
                LevelEvent::Sound { sound, pitch, .. }
                    if sound.as_ref() == "minecraft:block.note_block.harp" && *pitch == 0.5
            )));
        }
    }
}

#[test]
#[ignore = "daily"]
fn a_note_plays_the_instrument_and_note_the_level_chose() {
    let mut w = world!();
    let bell = data::INSTRUMENTS.iter().position(|n| *n == "bell").unwrap() as u8;
    w.level.note_answer = Some(Some((bell, 5)));
    let (sounds, particles, game_event) = play_note(&mut w);
    // NoteBlock.getPitchFromNote: 2^((note - 12) / 12).
    let pitch = 2f64.powf(-7.0 / 12.0) as f32;
    assert_eq!(sounds, [("minecraft:block.note_block.bell".into(), pitch)]);
    // The block event runs once the note block took the power.
    let played = w.id(
        "note_block",
        &[("instrument", "bell"), ("note", "5"), ("powered", "true")],
    );
    assert_eq!(particles, [played]);
    assert!(game_event);
}

#[test]
#[ignore = "daily"]
fn a_stopped_note_still_tunes_the_block() {
    let mut w = world!();
    let pos = BlockPos::new(0, 1, 0);
    let harp = w.id(
        "note_block",
        &[("instrument", "harp"), ("note", "0"), ("powered", "false")],
    );
    w.put(pos, harp);
    w.level.note_answer = Some(None);
    assert_eq!(w.use_block(pos), InteractionResult::Success);
    assert_eq!(w.prop(pos, "note"), "1");
    // NoteBlock.useWithoutItem plays with its player.
    assert_eq!(*w.level.note_players.borrow(), [true]);
    w.full_tick();
    assert!(!w.level.events.iter().any(|event| matches!(
        event,
        LevelEvent::GameEvent {
            event: "minecraft:note_block_play",
            ..
        } | LevelEvent::Sound { .. }
    )));
}

#[test]
#[ignore = "daily"]
fn a_stopped_note_makes_no_sound_or_game_event() {
    let mut w = world!();
    let (sounds, _, game_event) = play_note(&mut w);
    assert_eq!(
        sounds,
        [(
            "minecraft:block.note_block.harp".into(),
            2f64.powf(-1.0) as f32
        )]
    );
    assert!(game_event);
    let mut w = world!();
    w.level.note_answer = Some(None);
    let (sounds, particles, game_event) = play_note(&mut w);
    assert!(sounds.is_empty() && particles.is_empty() && !game_event);
    // NoteBlock.neighborChanged plays with no player.
    assert_eq!(*w.level.note_players.borrow(), [false]);
}

#[test]
#[ignore = "daily"]
fn a_refused_portal_leaves_the_fire_in_its_frame() {
    for refuse in [false, true] {
        let mut w = world!();
        w.level.refuse_portals = refuse;
        let obsidian = w.id("obsidian", &[]);
        // An empty frame along X, two wide and three high, inside x 0..=1, y 1..=3.
        for x in 0..=1 {
            w.put(BlockPos::new(x, 0, 0), obsidian);
            w.put(BlockPos::new(x, 4, 0), obsidian);
        }
        for y in 1..=3 {
            w.put(BlockPos::new(-1, y, 0), obsidian);
            w.put(BlockPos::new(2, y, 0), obsidian);
        }
        let fire = w.id(
            "fire",
            &[
                ("age", "0"),
                ("east", "false"),
                ("north", "false"),
                ("south", "false"),
                ("up", "false"),
                ("west", "false"),
            ],
        );
        w.set(BlockPos::new(0, 1, 0), fire);
        let block = |w: &World, p| w.name(p).split('[').next().unwrap().to_owned();
        let expected = if refuse {
            ["fire", "air"]
        } else {
            ["nether_portal", "nether_portal"]
        };
        assert_eq!(
            [
                block(&w, BlockPos::new(0, 1, 0)),
                block(&w, BlockPos::new(1, 3, 0))
            ],
            expected
        );
    }
}

/// #8490 carpet duplication machine: four slime blocks, a sticky piston, a dead
/// wall coral fan and three carpets on the slime column's far side.
#[test]
#[ignore = "daily"]
fn carpet_duplication_machine_8490() {
    let mut w = world!();
    w.floor(0, 10, "stone");
    let slime = w.id("slime_block", &[]);
    let air = w.b().air();
    let piston = w.id("sticky_piston", &[("facing", "west")]);
    let power = w.id("redstone_block", &[]);
    let fan = w.id(
        "dead_tube_coral_wall_fan",
        &[("facing", "west"), ("waterlogged", "false")],
    );
    let carpet = w.id("white_carpet", &[]);
    w.set(
        BlockPos::new(4, 1, 0),
        w.id("grass_block", &[("snowy", "false")]),
    );
    for y in 2..6 {
        w.set(BlockPos::new(3, y, 0), slime);
    }
    w.set(BlockPos::new(4, 2, 0), piston);
    w.set(BlockPos::new(2, 2, 0), fan);
    for y in 3..6 {
        w.set(BlockPos::new(2, y, 0), carpet);
    }
    w.set(BlockPos::new(5, 2, 0), power);
    let fan_name = |w: &mut World, x: i32, y: i32| w.name(BlockPos::new(x, y, 0));
    for _ in 0..6 {
        w.full_tick();
    }
    // Pushed one block west: the column lands with its fan and carpets (the
    // fan reads the slime block still shown as a finished moving piston).
    for y in 2..6 {
        assert_eq!(w.get(BlockPos::new(2, y, 0)), slime, "slime y={y}");
    }
    assert!(fan_name(&mut w, 1, 2).starts_with("dead_tube_coral_wall_fan"));
    for y in 3..6 {
        assert_eq!(w.get(BlockPos::new(1, y, 0)), carpet, "carpet y={y}");
    }
    w.set(BlockPos::new(5, 2, 0), air);
    for _ in 0..6 {
        w.full_tick();
    }
    // Pulled back: the machine is whole again at its start.
    for y in 2..6 {
        assert_eq!(w.get(BlockPos::new(3, y, 0)), slime, "pulled slime y={y}");
    }
    assert!(fan_name(&mut w, 2, 2).starts_with("dead_tube_coral_wall_fan"));
    for y in 3..6 {
        assert_eq!(w.get(BlockPos::new(2, y, 0)), carpet, "pulled carpet y={y}");
    }
}

#[test]
#[ignore = "daily"]
fn a_rail_on_a_block_a_piston_pushes_pops_off() {
    // PistonBaseBlock.moveBlocks writes the arriving blocks as `moving_piston`
    // and then updates the neighbours of every source cell. The rail on the
    // second stone asks whether that cell supports it: vanilla reads the moving
    // block's shape offset by `progress - 1`, a whole block back at progress 0,
    // so nothing holds the rail and it pops, though another stone arrives under
    // it (dynamic_support pins the moving shape's support against vanilla).
    let mut w = world!();
    w.floor(0, 10, "stone");
    let piston = w.id("piston", &[("facing", "east")]);
    let stone = w.id("stone", &[]);
    let rail = w.id("rail", &[]);
    let power = w.id("redstone_block", &[]);
    let piston_pos = BlockPos::new(0, 1, 0);
    let rail_pos = BlockPos::new(2, 2, 0);
    w.set(piston_pos, piston);
    w.set(BlockPos::new(1, 1, 0), stone);
    w.set(BlockPos::new(2, 1, 0), stone);
    w.set(rail_pos, rail);
    w.set(BlockPos::new(-1, 1, 0), power);
    for _ in 0..4 {
        w.full_tick();
    }
    assert_eq!(w.prop(piston_pos, "extended"), "true");
    assert_eq!(w.name(BlockPos::new(2, 1, 0)), "stone[]");
    assert_eq!(w.name(BlockPos::new(3, 1, 0)), "stone[]");
    assert_eq!(w.name(rail_pos), "air[]");
}

#[test]
#[ignore = "daily"]
fn a_rail_riding_on_slime_stays_on_it() {
    // #8111: the slime block carries the rail on top of it. The rail's block
    // entity can finish while the slime's still holds `moving_piston` at
    // progress 1, whose shape is the slime block in its cell, so the rail is
    // supported both ways.
    let mut w = world!();
    w.floor(0, 10, "stone");
    let piston = w.id("sticky_piston", &[("facing", "east")]);
    let slime = w.id("slime_block", &[]);
    let rail = w.id("rail", &[]);
    let power = w.id("redstone_block", &[]);
    let air = w.b().air();
    let piston_pos = BlockPos::new(0, 1, 0);
    let power_pos = BlockPos::new(-1, 1, 0);
    w.set(piston_pos, piston);
    w.set(BlockPos::new(1, 1, 0), slime);
    w.set(BlockPos::new(1, 2, 0), rail);
    w.set(power_pos, power);
    for _ in 0..4 {
        w.full_tick();
    }
    assert_eq!(w.prop(piston_pos, "extended"), "true");
    assert_eq!(w.name(BlockPos::new(2, 1, 0)), "slime_block[]");
    let pushed = w.name(BlockPos::new(2, 2, 0));
    assert!(pushed.starts_with("rail"), "pushed: got {pushed}");
    w.set(power_pos, air);
    for _ in 0..4 {
        w.full_tick();
    }
    assert_eq!(w.prop(piston_pos, "extended"), "false");
    let pulled = w.name(BlockPos::new(1, 2, 0));
    assert!(pulled.starts_with("rail"), "pulled back: got {pulled}");
}

#[test]
#[ignore = "daily"]
fn fresh_chunk_block_events_do_not_wait_for_ticking_readiness() {
    for (ticketed, ready) in [(true, false), (false, true), (true, true), (false, false)] {
        let mut w = world!();
        w.level.tick_ready = ready;
        w.level.block_events_ready = ticketed;
        let pos = BlockPos::new(0, 1, 0);
        let piston = w.id("piston", &[("facing", "up")]);
        w.set(BlockPos::new(0, 0, 0), w.id("redstone_block", &[]));
        w.set(pos, piston);
        assert_eq!(w.ticks.block_events.len(), 1, "placement queues an event");
        w.f.behaviours.tick_level_blocks(&mut w.level, &mut w.ticks);
        assert_eq!(
            w.prop(pos, "extended"),
            ticketed.to_string(),
            "ticketed={ticketed}, ticking={ready}"
        );
        assert_eq!(w.ticks.block_events.is_empty(), ticketed);
        if ticketed {
            assert!(!w.ticks.moving_pistons.is_empty());
            w.f.behaviours
                .tick_block_entities(&mut w.level, &mut w.ticks);
            assert_eq!(
                w.ticks.moving_pistons[0].1.progress > 0.0,
                ready,
                "moving piston entities still require ticking readiness"
            );
        } else {
            w.level.block_events_ready = true;
            w.f.behaviours.tick_level_blocks(&mut w.level, &mut w.ticks);
            assert_eq!(
                w.prop(pos, "extended"),
                "true",
                "deferred events run once ticketed"
            );
            assert!(w.ticks.block_events.is_empty());
        }
    }
}

#[test]
#[ignore = "daily"]
fn fresh_chunk_sculk_charge_does_not_wait_for_ticking_readiness() {
    for (ticketed, ready) in [(true, false), (false, true), (true, true), (false, false)] {
        let mut w = world!();
        w.level.tick_ready = ready;
        w.level.block_events_ready = ticketed;
        let origin = BlockPos::new(0, 1, 0);
        let mut spreader = sculk::SculkSpreader::default();
        let mut cursor = sculk::ChargeCursor::new(origin, 5);
        cursor.update_delay = 2;
        spreader.add_cursor(cursor);
        w.f.behaviours.sculk_update_cursors(
            &mut w.level,
            &mut w.ticks,
            &mut spreader,
            origin,
            false,
        );
        assert_eq!(
            spreader.cursors[0].update_delay,
            if ticketed { 1 } else { 2 },
            "ticketed={ticketed}, ticking={ready}"
        );
    }
}

mod barrel;
mod brittle_ice;
#[cfg(test)]
mod removal {
    include!("tests/removal.rs");
}
mod fluid_interactions;
mod fluid_tick;
mod interact;
mod pistons;
mod portals;
mod redstone;
mod respawn_anchor;

/// `ShulkerBoxBlockEntity.doNeighborUpdates`: the neighbours' shape updates
/// (flag 3) and then their `neighborChanged`, at the four points in
/// `ShulkerBoxBlockEntity.tick` where a lid starts or finishes moving.
#[test]
#[ignore = "daily"]
fn a_shulker_lid_updates_the_shapes_and_redstone_of_its_neighbours() {
    struct Observer {
        inner: TestLevel,
        seen: RefCell<Vec<(BlockPos, BlockStateId, BlockId, bool)>>,
    }
    impl crate::level::BlockEntityNeighbors for Observer {}
    impl LevelAccess for Observer {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.inner.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.inner.set_raw(pos, state)
        }
        fn is_loaded(&self, _pos: BlockPos) -> bool {
            true
        }
        fn random(&mut self) -> &mut LegacyRandom {
            self.inner.random()
        }
        fn game_time(&self) -> i64 {
            self.inner.game_time()
        }
        fn observe_neighbor_changed(
            &mut self,
            _ticks: &mut Ticks,
            pos: BlockPos,
            state: BlockStateId,
            changed: BlockId,
            moved: bool,
        ) -> bool {
            assert_eq!(self.block_state(pos), state);
            self.seen.borrow_mut().push((pos, state, changed, moved));
            false
        }
    }
    let f = fixture();
    let b = &f.behaviours;
    let mut level = Observer {
        inner: TestLevel::new(b),
        seen: RefCell::new(Vec::new()),
    };
    let mut ticks = Ticks::new(0);
    let pos = BlockPos::new(0, 0, 0);
    let state = b.air();
    b.shulker_neighbor_updates(&mut level, &mut ticks, pos, state);
    let expected = [
        (-1, 0, 0),
        (1, 0, 0),
        (0, -1, 0),
        (0, 1, 0),
        (0, 0, -1),
        (0, 0, 1),
    ];
    let seen = level.seen.borrow();
    assert_eq!(seen.len(), expected.len(), "{seen:?}");
    for (event, (x, y, z)) in seen.iter().zip(expected) {
        assert_eq!(
            *event,
            (BlockPos::new(x, y, z), state, b.block(state), false)
        );
    }
}

#[test]
#[ignore = "daily"]
fn observe_neighbor_changed_can_write_blocks_and_bounds_recursion() {
    struct Writer<'a> {
        b: &'a Behaviours,
        inner: TestLevel,
        target: BlockPos,
        replacement: BlockStateId,
        toggle_a: Option<(BlockPos, BlockStateId, BlockStateId)>,
        toggle_b: Option<(BlockPos, BlockStateId, BlockStateId)>,
        calls: usize,
    }
    impl crate::level::BlockEntityNeighbors for Writer<'_> {}
    impl LevelAccess for Writer<'_> {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.inner.block_state(pos)
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            self.inner.set_raw(pos, state)
        }
        fn is_loaded(&self, _pos: BlockPos) -> bool {
            true
        }
        fn random(&mut self) -> &mut LegacyRandom {
            self.inner.random()
        }
        fn game_time(&self) -> i64 {
            self.inner.game_time()
        }
        fn observe_neighbor_changed(
            &mut self,
            ticks: &mut Ticks,
            pos: BlockPos,
            state: BlockStateId,
            _changed: BlockId,
            _moved: bool,
        ) -> bool {
            self.calls += 1;
            if pos == self.target {
                let replacement = self.replacement;
                self.b
                    .set_block(self, ticks, pos, replacement, flags::UPDATE_ALL);
                return true;
            }
            for toggle in [self.toggle_a, self.toggle_b].into_iter().flatten() {
                if pos == toggle.0 {
                    let next = if state == toggle.1 {
                        toggle.2
                    } else {
                        toggle.1
                    };
                    self.b.set_block(self, ticks, pos, next, flags::UPDATE_ALL);
                    return true;
                }
            }
            false
        }
    }
    let f = fixture();
    let b = &f.behaviours;
    let stone = f.registry.default_state("minecraft:stone").unwrap();
    let glass = f.registry.default_state("minecraft:glass").unwrap();
    let glowstone = f.registry.default_state("minecraft:glowstone").unwrap();
    let redstone = f
        .registry
        .default_state("minecraft:redstone_block")
        .unwrap();
    let lamp = f.registry.default_state("minecraft:redstone_lamp").unwrap();

    // 1. Immediate block write inside `observe_neighbor_changed` lands in the same tick
    //    (no scheduled tick) and skips vanilla's handler when `pos` itself was replaced.
    let target = BlockPos::new(1, 64, 0);
    let mut level = Writer {
        b,
        inner: TestLevel::new(b),
        target,
        replacement: glowstone,
        toggle_a: None,
        toggle_b: None,
        calls: 0,
    };
    level.inner.set_raw(target, lamp);
    let mut ticks = Ticks::new(0);
    b.set_block(
        &mut level,
        &mut ticks,
        BlockPos::new(0, 64, 0),
        redstone,
        flags::UPDATE_ALL,
    );
    assert_eq!(
        level.block_state(target),
        glowstone,
        "write inside observe_neighbor_changed must take effect immediately without being overwritten by stale vanilla lamp handling"
    );
    assert!(
        !ticks.has_block_tick(target, b.block(lamp)),
        "no scheduled tick should be queued"
    );

    // 2. Recursive neighbour writes queue on `updater.added` and stop at `updater.max`.
    let a = BlockPos::new(10, 64, 0);
    let c = BlockPos::new(11, 64, 0);
    let mut level = Writer {
        b,
        inner: TestLevel::new(b),
        target: BlockPos::new(-99, 0, 0),
        replacement: glowstone,
        toggle_a: Some((a, glass, stone)),
        toggle_b: Some((c, glass, stone)),
        calls: 0,
    };
    level.inner.set_raw(a, glass);
    level.inner.set_raw(c, glass);
    let mut ticks = Ticks::new(0);
    ticks.set_max_chained_neighbor_updates(12);
    b.set_block(
        &mut level,
        &mut ticks,
        BlockPos::new(9, 64, 0),
        redstone,
        flags::UPDATE_ALL,
    );
    assert!(
        level.calls > 2,
        "recursive neighbour writes should chain across adjacent blocks"
    );
    assert!(
        level.calls <= 80,
        "recursive neighbour writes must stay bounded by updater.max (got {} calls)",
        level.calls
    );
}

#[test]
#[ignore = "daily"]
fn piston_rail_duper_respects_disable_rail_duplication() {
    for disable_dupe in [false, true] {
        let mut w = world!();
        w.level.disable_rail_duplication = disable_dupe;
        w.floor(0, 10, "stone");
        let base = BlockPos::new(0, 5, 0);
        let piston = w.id("sticky_piston", &[("facing", "east")]);
        let slime = w.id("slime_block", &[]);
        let rail = w.id("rail", &[]);
        let torch = w.id("wall_torch", &[("facing", "north")]);
        let power = w.id("redstone_block", &[]);
        w.put(base, piston);
        w.put(base.offset(1, 0, 0), slime);
        w.put(base.offset(2, 0, 0), slime);
        w.put(base.offset(2, -1, 0), slime);
        w.put(base.offset(2, -2, 0), slime);
        w.put(base.offset(2, -2, -1), slime);
        w.put(base.offset(1, -2, -1), slime);
        w.put(base.offset(2, -1, -1), rail);
        w.put(base.offset(2, 0, -1), torch);
        w.set(base.offset(-1, 0, 0), power);
        for _ in 0..6 {
            w.full_tick();
        }
        assert_eq!(w.prop(base, "extended"), "true", "piston must extend");
        let rail_block = w.b().block(rail);
        let placed = w
            .level
            .blocks
            .values()
            .filter(|&&s| w.b().block(s) == rail_block)
            .count();
        let dropped = w
            .level
            .events
            .iter()
            .filter(|e| {
                matches!(e, LevelEvent::DropResources { state, .. } if w.b().block(*state) == rail_block)
            })
            .count();
        if !disable_dupe {
            assert_eq!(
                (placed, dropped),
                (1, 1),
                "vanilla rail duplication stays intact when disable_rail_duplication = false"
            );
        } else {
            assert_eq!(
                placed + dropped,
                1,
                "total rails must be conserved when disable_rail_duplication = true (placed={placed}, dropped={dropped})"
            );
            assert_eq!(placed, 0);
            assert_eq!(dropped, 1);
        }
    }

    // Normal rail movement on a slime block (no mid-push breakage) stays unaffected when disabled.
    let mut w = world!();
    w.level.disable_rail_duplication = true;
    w.floor(0, 10, "stone");
    let piston = w.id("sticky_piston", &[("facing", "east")]);
    let slime = w.id("slime_block", &[]);
    let rail = w.id("rail", &[]);
    let power = w.id("redstone_block", &[]);
    w.set(BlockPos::new(0, 1, 0), piston);
    w.set(BlockPos::new(1, 1, 0), slime);
    w.set(BlockPos::new(1, 2, 0), rail);
    w.set(BlockPos::new(-1, 1, 0), power);
    for _ in 0..6 {
        w.full_tick();
    }
    let rail_block = w.b().block(rail);
    assert_eq!(w.b().block(w.get(BlockPos::new(2, 2, 0))), rail_block);
    let dropped = w
        .level
        .events
        .iter()
        .filter(|e| {
            matches!(e, LevelEvent::DropResources { state, .. } if w.b().block(*state) == rail_block)
        })
        .count();
    assert_eq!(dropped, 0);
}

#[test]
#[ignore = "daily"]
fn piston_carpet_duper_respects_disable_carpet_duplication() {
    for disable_dupe in [false, true] {
        let mut w = world!();
        w.level.disable_carpet_duplication = disable_dupe;
        w.floor(0, 10, "stone");
        let slime = w.id("slime_block", &[]);
        let air = w.b().air();
        let piston = w.id("sticky_piston", &[("facing", "west")]);
        let power = w.id("redstone_block", &[]);
        let fan = w.id(
            "dead_tube_coral_wall_fan",
            &[("facing", "west"), ("waterlogged", "false")],
        );
        let carpet = w.id("white_carpet", &[]);
        w.set(
            BlockPos::new(4, 1, 0),
            w.id("grass_block", &[("snowy", "false")]),
        );
        for y in 2..6 {
            w.set(BlockPos::new(3, y, 0), slime);
        }
        w.set(BlockPos::new(4, 2, 0), piston);
        w.set(BlockPos::new(2, 2, 0), fan);
        for y in 3..6 {
            w.set(BlockPos::new(2, y, 0), carpet);
        }
        w.set(BlockPos::new(5, 2, 0), power);
        for _ in 0..6 {
            w.full_tick();
        }
        w.set(BlockPos::new(5, 2, 0), air);
        for _ in 0..6 {
            w.full_tick();
        }
        let carpet_block = w.b().block(carpet);
        let placed = w
            .level
            .blocks
            .values()
            .filter(|&&s| w.b().block(s) == carpet_block)
            .count();
        let dropped = w
            .level
            .events
            .iter()
            .filter(|e| {
                matches!(e, LevelEvent::DropResources { state, .. } if w.b().block(*state) == carpet_block)
            })
            .count();
        if !disable_dupe {
            assert_eq!(
                (placed, dropped),
                (3, 3),
                "vanilla carpet duplication stays intact when disable_carpet_duplication = false"
            );
        } else {
            assert_eq!(
                placed + dropped,
                3,
                "total carpets must be conserved when disable_carpet_duplication = true (placed={placed}, dropped={dropped})"
            );
            assert_eq!(placed, 0);
            assert_eq!(dropped, 3);
        }
    }

    // Normal carpet movement on a slime block (no mid-push breakage) stays unaffected when disabled.
    let mut w = world!();
    w.level.disable_carpet_duplication = true;
    w.floor(0, 10, "stone");
    let piston = w.id("sticky_piston", &[("facing", "east")]);
    let slime = w.id("slime_block", &[]);
    let carpet = w.id("white_carpet", &[]);
    let power = w.id("redstone_block", &[]);
    w.set(BlockPos::new(0, 1, 0), piston);
    w.set(BlockPos::new(1, 1, 0), slime);
    w.set(BlockPos::new(1, 2, 0), carpet);
    w.set(BlockPos::new(-1, 1, 0), power);
    for _ in 0..6 {
        w.full_tick();
    }
    assert_eq!(w.get(BlockPos::new(2, 2, 0)), carpet);
    let carpet_block = w.b().block(carpet);
    let dropped = w
        .level
        .events
        .iter()
        .filter(|e| {
            matches!(e, LevelEvent::DropResources { state, .. } if w.b().block(*state) == carpet_block)
        })
        .count();
    assert_eq!(dropped, 0);
}

#[test]
#[ignore = "daily"]
fn tnt_duper_works_with_rail_and_carpet_duplication_disabled() {
    let f = fixture();
    let mut w = World::new(f);
    w.level.disable_rail_duplication = true;
    w.level.disable_carpet_duplication = true;
    let base = BlockPos::new(0, 2, 0);
    let piston = w.id("sticky_piston", &[("facing", "east")]);
    let slime = w.id("slime_block", &[]);
    let tnt = w.id("tnt", &[]);
    let torch = w.id("wall_torch", &[("facing", "north")]);
    let power = w.id("redstone_block", &[]);
    w.put(base, piston);
    w.put(base.offset(1, 0, 0), slime);
    w.put(base.offset(2, 0, 0), slime);
    w.put(base.offset(2, -1, 0), slime);
    w.put(base.offset(2, -1, -1), tnt);
    w.put(base.offset(2, 0, -1), torch);
    w.put(base.offset(2, -1, -2), power);
    w.put(base.offset(-1, 0, 0), power);
    f.behaviours.handle_neighbor_changed(
        &mut w.level,
        &mut w.ticks,
        base,
        f.behaviours.block(power),
    );
    w.ticks.begin_handling_tick();
    f.behaviours.run_block_events(&mut w.level, &mut w.ticks);
    w.ticks.end_handling_tick();
    for _ in 0..10 {
        w.level.time += 1;
        f.behaviours.tick_block_entities(&mut w.level, &mut w.ticks);
    }
    assert_eq!(
        w.get(base.offset(3, -1, -1)),
        tnt,
        "original TNT block must survive"
    );
    let primed = w
        .level
        .events
        .iter()
        .filter(|e| matches!(e, LevelEvent::PrimeTnt { .. }))
        .count();
    assert_eq!(
        primed, 1,
        "TNT entity duper must keep working with rail/carpet duplication disabled"
    );
}

#[test]
#[ignore = "daily"]
fn piston_tnt_duper_respects_disable_tnt_duplication() {
    let f = fixture();
    for disable_dupe in [false, true] {
        let mut w = World::new(f);
        w.level.disable_tnt_duplication = disable_dupe;
        let base = BlockPos::new(0, 2, 0);
        let piston = w.id("sticky_piston", &[("facing", "east")]);
        let slime = w.id("slime_block", &[]);
        let tnt = w.id("tnt", &[]);
        let torch = w.id("wall_torch", &[("facing", "north")]);
        let power = w.id("redstone_block", &[]);
        w.put(base, piston);
        w.put(base.offset(1, 0, 0), slime);
        w.put(base.offset(2, 0, 0), slime);
        w.put(base.offset(2, -1, 0), slime);
        w.put(base.offset(2, -1, -1), tnt);
        w.put(base.offset(2, 0, -1), torch);
        w.put(base.offset(2, -1, -2), power);
        w.put(base.offset(-1, 0, 0), power);
        f.behaviours.handle_neighbor_changed(
            &mut w.level,
            &mut w.ticks,
            base,
            f.behaviours.block(power),
        );
        w.ticks.begin_handling_tick();
        f.behaviours.run_block_events(&mut w.level, &mut w.ticks);
        w.ticks.end_handling_tick();
        for _ in 0..10 {
            w.level.time += 1;
            f.behaviours.tick_block_entities(&mut w.level, &mut w.ticks);
        }
        let tnt_block = w.b().block(tnt);
        let placed = w
            .level
            .blocks
            .values()
            .filter(|&&s| w.b().block(s) == tnt_block)
            .count();
        let primed = w
            .level
            .events
            .iter()
            .filter(|e| matches!(e, LevelEvent::PrimeTnt { .. }))
            .count();
        if !disable_dupe {
            assert_eq!(
                w.get(base.offset(3, -1, -1)),
                tnt,
                "vanilla TNT duplication stays intact when disable_tnt_duplication = false"
            );
            assert_eq!((placed, primed), (1, 1));
        } else {
            assert_eq!(
                w.get(base.offset(3, -1, -1)),
                w.b().air(),
                "moving TNT copy must be cancelled when disable_tnt_duplication = true"
            );
            assert!(
                w.level.sent_block_updates.contains(&base.offset(3, -1, -1)),
                "cancelled moving TNT target must sync to remote clients"
            );
            assert_eq!(
                (placed, primed),
                (0, 1),
                "total TNT must be conserved when disable_tnt_duplication = true (placed={placed}, primed={primed})"
            );
        }
    }

    // Early-cancellation path: TNT is primed by an earlier iteration of `to_push.rev()` before
    // its own `moving_piston` is placed, so `target` stays air and must still call
    // `send_block_updated(target)` to clear client-side piston-event prediction.
    let mut w = World::new(f);
    w.level.disable_tnt_duplication = true;
    let base = BlockPos::new(0, 4, 0);
    let piston = w.id("sticky_piston", &[("facing", "east")]);
    let slime = w.id("slime_block", &[]);
    let tnt = w.id("tnt", &[]);
    let torch = w.id("wall_torch", &[("facing", "south")]);
    let power = w.id("redstone_block", &[]);
    w.put(base, piston);
    w.put(base.offset(1, 0, 0), slime);
    w.put(base.offset(1, -1, 0), tnt);
    w.put(base.offset(1, -2, 0), power);
    w.put(base.offset(1, 0, -1), slime);
    w.put(base.offset(1, 0, -2), slime);
    w.put(base.offset(1, -1, -2), slime);
    w.put(base.offset(0, -1, -2), slime);
    w.put(base.offset(1, -1, -1), torch);
    w.put(base.offset(-1, 0, 0), power);
    f.behaviours.handle_neighbor_changed(
        &mut w.level,
        &mut w.ticks,
        base,
        f.behaviours.block(power),
    );
    w.ticks.begin_handling_tick();
    f.behaviours.run_block_events(&mut w.level, &mut w.ticks);
    w.ticks.end_handling_tick();
    for _ in 0..10 {
        w.level.time += 1;
        f.behaviours.tick_block_entities(&mut w.level, &mut w.ticks);
    }
    let early_target = base.offset(2, -1, 0);
    assert_eq!(w.get(early_target), w.b().air());
    assert!(
        w.level.sent_block_updates.contains(&early_target),
        "early-cancelled TNT target must call send_block_updated for client sync"
    );
    let primed = w
        .level
        .events
        .iter()
        .filter(|e| matches!(e, LevelEvent::PrimeTnt { .. }))
        .count();
    assert_eq!(primed, 1);

    // Deletion-loop priming path: a pushed neighbor removed earlier in `delete_after`
    // triggers `affect_neighbors_after_removal` while a powered observer still powers the TNT,
    // priming the TNT mid-deletion-loop.
    for disable_dupe in [false, true] {
        let mut w = World::new(f);
        w.level.disable_tnt_duplication = disable_dupe;
        let base = BlockPos::new(0, 2, 0);
        let piston = w.id("sticky_piston", &[("facing", "east")]);
        let slime = w.id("slime_block", &[]);
        let tnt = w.id("tnt", &[]);
        let rod = w.id("lightning_rod", &[("facing", "up"), ("powered", "true")]);
        let observer = w.id("observer", &[("facing", "north"), ("powered", "true")]);
        let power = w.id("redstone_block", &[]);
        w.put(base, piston);
        w.put(base.offset(1, 0, 0), slime);
        w.put(base.offset(2, 0, 0), slime);
        w.put(base.offset(2, 1, 0), slime);
        w.put(base.offset(2, -1, 0), slime);
        w.put(base.offset(2, -1, -1), tnt);
        w.put(base.offset(2, 1, -1), rod);
        w.put(base.offset(2, -1, -2), observer);
        w.put(base.offset(-1, 0, 0), power);
        f.behaviours.handle_neighbor_changed(
            &mut w.level,
            &mut w.ticks,
            base,
            f.behaviours.block(power),
        );
        w.ticks.begin_handling_tick();
        f.behaviours.run_block_events(&mut w.level, &mut w.ticks);
        w.ticks.end_handling_tick();
        for _ in 0..10 {
            w.level.time += 1;
            f.behaviours.tick_block_entities(&mut w.level, &mut w.ticks);
        }
        let target = base.offset(3, -1, -1);
        let tnt_block = w.b().block(tnt);
        let placed = w
            .level
            .blocks
            .values()
            .filter(|&&s| w.b().block(s) == tnt_block)
            .count();
        let primed = w
            .level
            .events
            .iter()
            .filter(|e| matches!(e, LevelEvent::PrimeTnt { .. }))
            .count();
        if !disable_dupe {
            assert_eq!(w.get(target), tnt);
            assert_eq!((placed, primed), (1, 1));
        } else {
            assert_eq!(w.get(target), w.b().air());
            assert!(w.level.sent_block_updates.contains(&target));
            assert_eq!((placed, primed), (0, 1));
        }
    }

    // Normal TNT priming via redstone stays unaffected when disable_tnt_duplication = true.
    let mut w = World::new(f);
    w.level.disable_tnt_duplication = true;
    let tnt = w.id("tnt", &[]);
    let power = w.id("redstone_block", &[]);
    let tnt_pos = BlockPos::new(0, 2, 0);
    w.set(tnt_pos, tnt);
    w.set(tnt_pos.offset(1, 0, 0), power);
    assert_eq!(w.get(tnt_pos), w.b().air());
    let primed = w
        .level
        .events
        .iter()
        .filter(|e| matches!(e, LevelEvent::PrimeTnt { pos, .. } if *pos == tnt_pos))
        .count();
    assert_eq!(primed, 1, "normal redstone TNT priming must still work");

    // Normal pushing of an unprimed TNT block stays unaffected when disable_tnt_duplication = true.
    let mut w = World::new(f);
    w.level.disable_tnt_duplication = true;
    let piston = w.id("piston", &[("facing", "east")]);
    let tnt = w.id("tnt", &[]);
    let power = w.id("redstone_block", &[]);
    w.set(BlockPos::new(0, 2, 0), piston);
    w.set(BlockPos::new(1, 2, 0), tnt);
    w.set(BlockPos::new(-1, 2, 0), power);
    for _ in 0..6 {
        w.full_tick();
    }
    assert_eq!(
        w.get(BlockPos::new(2, 2, 0)),
        tnt,
        "unprimed TNT must still move normally when pushed by a piston"
    );
    assert!(
        !w.level
            .events
            .iter()
            .any(|e| matches!(e, LevelEvent::PrimeTnt { .. })),
        "pushing unprimed TNT must not prime it"
    );
}

#[cfg(test)]
mod sticky {
    include!("tests/sticky.rs");
}
