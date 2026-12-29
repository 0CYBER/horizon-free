//! `Level.setBlock`, `LevelChunk.setBlockState` and the
//! `CollectingNeighborUpdater` that orders neighbour and shape updates.
use super::{
    LevelAccess, LevelEvent, Signals, Sim, classes::Class, flags, orientation::Orientation,
    states::BlockId,
};
use crate::{fluid::FluidState, registry::BlockStateId};
use horizon_core::{
    geometry::Direction,
    position::BlockPos,
    random::LegacyRandom,
    ticks::{ScheduleResult, TickPriority},
};

/// `NeighborUpdater.UPDATE_ORDER`.
pub(crate) const UPDATE_ORDER: [Direction; 6] = [
    Direction::West,
    Direction::East,
    Direction::Down,
    Direction::Up,
    Direction::North,
    Direction::South,
];
/// `BlockBehaviour.UPDATE_SHAPE_ORDER`.
pub(crate) const UPDATE_SHAPE_ORDER: [Direction; 6] = [
    Direction::West,
    Direction::East,
    Direction::North,
    Direction::South,
    Direction::Down,
    Direction::Up,
];
pub(crate) const HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// `MinecraftServer.getMaxChainedNeighborUpdates` default.
const MAX_CHAINED_NEIGHBOR_UPDATES: i32 = 1_000_000;

pub(crate) fn rel(pos: BlockPos, direction: Direction) -> BlockPos {
    let [x, y, z] = direction.normal();
    pos.offset(x, y, z)
}
pub(crate) fn above(pos: BlockPos) -> BlockPos {
    pos.offset(0, 1, 0)
}
pub(crate) fn below(pos: BlockPos) -> BlockPos {
    pos.offset(0, -1, 0)
}

#[derive(Clone, Copy, Debug)]
enum Update {
    Shape {
        direction: Direction,
        neighbor_state: BlockStateId,
        pos: BlockPos,
        neighbor_pos: BlockPos,
        flags: i32,
        limit: i32,
    },
    Simple {
        pos: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
    },
    Full {
        state: BlockStateId,
        pos: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
        moved: bool,
    },
    Multi {
        source: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
        skip: Option<Direction>,
        index: usize,
    },
}

enum Step {
    Shape {
        direction: Direction,
        neighbor_state: BlockStateId,
        pos: BlockPos,
        neighbor_pos: BlockPos,
        flags: i32,
        limit: i32,
    },
    Neighbor {
        state: Option<BlockStateId>,
        pos: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
        moved: bool,
    },
}

pub(crate) struct NeighborUpdater {
    stack: Vec<Update>,
    added: Vec<Update>,
    /// State-change notices of the writes made while the updates ran, in the order of the
    /// writes, heard once the updates have all run.
    notices: std::collections::VecDeque<(BlockPos, BlockStateId, BlockStateId)>,
    count: i32,
    /// `CollectingNeighborUpdater.maxChainedNeighborUpdates`: a negative value is no limit.
    pub(super) max: i32,
}

impl Default for NeighborUpdater {
    fn default() -> Self {
        Self {
            stack: Vec::new(),
            added: Vec::new(),
            notices: std::collections::VecDeque::new(),
            count: 0,
            max: MAX_CHAINED_NEIGHBOR_UPDATES,
        }
    }
}

impl Update {
    /// The position `CollectingNeighborUpdater.addAndRun` is given with the update.
    fn pos(&self) -> BlockPos {
        match *self {
            Self::Shape { pos, .. } | Self::Simple { pos, .. } | Self::Full { pos, .. } => pos,
            Self::Multi { source, .. } => source,
        }
    }
    /// `runNext`: the update to execute now and whether more remain.
    fn next(&mut self, level: &mut (impl LevelAccess + ?Sized)) -> (Step, bool) {
        match *self {
            Self::Shape {
                direction,
                neighbor_state,
                pos,
                neighbor_pos,
                flags,
                limit,
            } => (
                Step::Shape {
                    direction,
                    neighbor_state,
                    pos,
                    neighbor_pos,
                    flags,
                    limit,
                },
                false,
            ),
            Self::Simple {
                pos,
                block,
                orientation,
            } => (
                Step::Neighbor {
                    state: None,
                    pos,
                    block,
                    orientation,
                    moved: false,
                },
                false,
            ),
            Self::Full {
                state,
                pos,
                block,
                orientation,
                moved,
            } => (
                Step::Neighbor {
                    state: Some(state),
                    pos,
                    block,
                    orientation,
                    moved,
                },
                false,
            ),
            Self::Multi {
                source,
                block,
                skip,
                ref mut orientation,
                ref mut index,
            } => {
                let direction = UPDATE_ORDER[*index];
                let state = level.block_state(rel(source, direction));
                let context = if level.redstone_experiments() {
                    let initial = orientation.get_or_insert_with(|| {
                        let initial = Orientation::random(level.random())
                            .with_side_bias(super::orientation::SideBias::Left);
                        skip.map_or(initial, |d| initial.with_front(d.opposite()))
                    });
                    Some(initial.with_front(direction))
                } else {
                    None
                };
                *index += 1;
                if *index < UPDATE_ORDER.len() && Some(UPDATE_ORDER[*index]) == skip {
                    *index += 1;
                }
                (
                    Step::Neighbor {
                        state: Some(state),
                        pos: rel(source, direction),
                        block,
                        orientation: context,
                        moved: false,
                    },
                    *index < UPDATE_ORDER.len(),
                )
            }
        }
    }
}

impl<L: LevelAccess + ?Sized> Sim<'_, L> {
    pub fn fluid_at(&self, pos: BlockPos) -> FluidState {
        self.b.fluid(self.state(pos))
    }
    pub fn random(&mut self) -> &mut LegacyRandom {
        self.level.random()
    }
    pub fn emit(&mut self, event: LevelEvent) {
        self.level.emit(event);
    }
    /// `TntBlock.prime` without a source: false on a client or with the
    /// `tnt_explodes` rule off, before anything is emitted. Else it announces
    /// the prime, then the primed sound and `prime_fuse` event, and answers
    /// true. Only an accepted prime draws the push angle (`new PrimedTnt`), so
    /// a refused prime leaves the level random untouched.
    pub fn prime_tnt(&mut self, pos: BlockPos) -> bool {
        if self.level.is_client_side() || !self.level.game_rules().tnt_explodes {
            return false;
        }
        // `new PrimedTnt` draws the push angle as the prime happens, before the primed sound and
        // whatever else this tick draws, so the draw belongs here and not to whoever handles the
        // event later.
        // `level.random.nextDouble() * (float) (Math.PI * 2)`.
        let rot = horizon_core::random::RandomSource::next_double(self.random())
            * f64::from(std::f32::consts::TAU);
        self.emit(LevelEvent::PrimeTnt { pos, rot });
        self.sound(
            pos,
            &std::sync::Arc::from("minecraft:entity.tnt.primed"),
            1.0,
            1.0,
        );
        // `prime(level, pos)` is `prime(level, pos, null)`: `gameEvent(null, PRIME_FUSE, pos)`.
        self.sourceless(|sim| sim.game_event(pos, "minecraft:prime_fuse"));
        true
    }
    pub fn level_event(&mut self, id: i32, pos: BlockPos, data: i32) {
        self.level_event_from(None, id, pos, data);
    }

    pub fn level_event_from(
        &mut self,
        source: Option<super::LevelEventPlayer>,
        id: i32,
        pos: BlockPos,
        data: i32,
    ) {
        self.level.emit(LevelEvent::LevelEvent {
            id,
            pos,
            data,
            source,
        });
    }
    pub fn sound(&mut self, pos: BlockPos, sound: &std::sync::Arc<str>, volume: f32, pitch: f32) {
        self.level.emit(LevelEvent::Sound {
            pos,
            sound: sound.clone(),
            volume,
            pitch,
        });
    }
    /// `Level.gameEvent`. Inside a neighbour or shape update, or [`Sim::sourceless`] code,
    /// vanilla's source entity is null (`NoteBlock.neighborChanged` plays `playNote(null, …)`),
    /// so the event is [`LevelEvent::GameEvent::sourceless`]; elsewhere the caller's actor
    /// is its source.
    pub fn game_event(&mut self, pos: BlockPos, event: &'static str) {
        let sourceless = self.posts_sourceless();
        self.level.emit(LevelEvent::GameEvent {
            pos,
            event,
            state: None,
            sourceless,
        });
    }
    /// `Level.gameEvent(event, pos, Context.of(state))`.
    pub fn game_event_state(&mut self, pos: BlockPos, event: &'static str, state: BlockStateId) {
        let sourceless = self.posts_sourceless();
        self.level.emit(LevelEvent::GameEvent {
            pos,
            event,
            state: Some(state),
            sourceless,
        });
    }
    /// Whether a game event posted now has no source entity in vanilla: the neighbour
    /// updater is running (`neighborChanged`, `updateShape` and what they call take no
    /// entity), or [`Sim::sourceless`] code is.
    fn posts_sourceless(&self) -> bool {
        self.ticks.updater.count > 0 || self.ticks.sourceless > 0
    }
    /// Runs `f` as vanilla code that has no entity to name (`onPlace`,
    /// `Level.destroyBlock(pos, drop)`): its game events are sourceless.
    pub(crate) fn sourceless<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.ticks.sourceless += 1;
        let out = f(self);
        self.ticks.sourceless -= 1;
        out
    }
    pub fn block_of(&self, state: BlockStateId) -> BlockId {
        self.b.table.block(state)
    }
    pub fn is_in_valid_bounds(&self, pos: BlockPos) -> bool {
        pos.y >= self.level.min_y()
            && pos.y < self.level.max_y()
            && (-30_000_000..30_000_000).contains(&pos.x)
            && (-30_000_000..30_000_000).contains(&pos.z)
    }

    // ---- scheduled ticks ----
    pub fn schedule_tick(&mut self, pos: BlockPos, block: BlockId, delay: i32) -> ScheduleResult {
        self.schedule_tick_priority(pos, block, delay, TickPriority::Normal)
    }
    pub fn schedule_tick_priority(
        &mut self,
        pos: BlockPos,
        block: BlockId,
        delay: i32,
        priority: TickPriority,
    ) -> ScheduleResult {
        let time = self.level.game_time();
        self.ticks.schedule_block(time, pos, block, delay, priority)
    }
    pub fn schedule_fluid_tick(
        &mut self,
        pos: BlockPos,
        fluid: crate::fluid::FluidKind,
        delay: i32,
    ) -> ScheduleResult {
        let time = self.level.game_time();
        self.ticks.schedule_fluid(time, pos, fluid, delay)
    }

    // ---- Level.setBlock ----
    pub fn set_block(&mut self, pos: BlockPos, state: BlockStateId, flags: i32) -> bool {
        self.set_block_limit(pos, state, flags, flags::UPDATE_LIMIT)
    }
    pub fn set_block_and_update(&mut self, pos: BlockPos, state: BlockStateId) -> bool {
        self.set_block(pos, state, flags::UPDATE_ALL)
    }
    pub fn set_block_limit(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        update_flags: i32,
        limit: i32,
    ) -> bool {
        if !self.is_in_valid_bounds(pos) || !self.level.is_loaded(pos) {
            return false;
        }
        let Some(old) = self.chunk_set_block_state(pos, state, update_flags) else {
            return false;
        };
        self.finish_block_change(pos, old, state, update_flags, limit);
        true
    }
    pub(super) fn finish_block_change(
        &mut self,
        pos: BlockPos,
        old: BlockStateId,
        state: BlockStateId,
        update_flags: i32,
        limit: i32,
    ) {
        let new = self.state(pos);
        if new == state {
            if update_flags & flags::UPDATE_CLIENTS != 0
                && (!self.level.is_client_side() || update_flags & flags::UPDATE_INVISIBLE == 0)
            {
                self.level.send_block_updated(pos);
            }
            // Level.updateNeighborsAt does nothing on a client. Only the server
            // reports analog outputs, but both sides update neighbour shapes.
            if update_flags & flags::UPDATE_NEIGHBORS != 0 && !self.level.is_client_side() {
                let old_block = self.block_of(old);
                self.update_neighbors_at(pos, old_block);
                if self.has_analog_output(state) {
                    let block = self.block_of(state);
                    self.update_neighbour_for_output_signal(pos, block);
                }
            }
            if update_flags & flags::UPDATE_KNOWN_SHAPE == 0 && limit > 0 {
                let neighbour_flags =
                    update_flags & !(flags::UPDATE_NEIGHBORS | flags::UPDATE_SUPPRESS_DROPS);
                self.update_indirect_neighbour_shapes(old, pos, neighbour_flags, limit - 1);
                self.update_neighbour_shapes(state, pos, neighbour_flags, limit - 1);
                self.update_indirect_neighbour_shapes(state, pos, neighbour_flags, limit - 1);
            }
            // Level.setBlock ends with updatePOIOnBlockStateChange (NeoForge's onBlockStateChange).
            self.notify_state_change(pos, old, state);
        }
    }
    /// A write inside a running neighbour update only queued its own updates, so its notice
    /// waits until they have all run, in the order of the writes, and is queued only when
    /// something listens; a write outside one has already run them.
    fn notify_state_change(&mut self, pos: BlockPos, old: BlockStateId, new: BlockStateId) {
        if self.ticks.updater.count == 0 {
            self.level.observe_block_state_change(pos, old, new);
        } else if self.level.observes_block_state_change(old, new) {
            self.ticks.updater.notices.push_back((pos, old, new));
        }
    }
    /// `LevelChunk.setBlockState`: the previous state when the write happened.
    fn chunk_set_block_state(
        &mut self,
        pos: BlockPos,
        state: BlockStateId,
        update_flags: i32,
    ) -> Option<BlockStateId> {
        let current = self.state(pos);
        if current == state {
            return None;
        }
        let old = self.level.set_raw(pos, state)?;
        if old == state {
            return None;
        }
        self.level.observe_block_changed(pos, old, state);
        let updates = self.remove_replaced_entity(pos, old, state, update_flags);
        if !self.run_placement_hooks(pos, old, state, update_flags, updates) {
            return None;
        }
        let landed = self.state(pos);
        if self.block_of(landed) == self.block_of(state) {
            self.ensure_placed_entity(pos, landed);
        }
        Some(old)
    }
    pub(super) fn ensure_placed_entity(&mut self, pos: BlockPos, state: BlockStateId) {
        self.level.ensure_block_entity(pos, state);
        if self.companion == Some(pos) {
            self.level.ensure_companion_block_entity(pos, state);
        }
    }
    /// Remove the previous entity in write order. Jukebox notifications belong with the
    /// other neighbour updates, which live mod features defer until every edit is installed.
    pub(super) fn remove_replaced_entity(
        &mut self,
        pos: BlockPos,
        old: BlockStateId,
        state: BlockStateId,
        update_flags: i32,
    ) -> u8 {
        let new_block = self.block_of(state);
        let block_changed = self.block_of(old) != new_block;
        let client_side = self.level.is_client_side();
        if !client_side && block_changed && self.b.instance_of(old, Class::Comparator) {
            // LevelChunk removes the old ComparatorBlockEntity with its output.
            let key = self.ticks.stored(pos);
            self.ticks.comparator_outputs.remove(&key);
        }
        // Both sides remove the entity, but only the server runs preRemoveSideEffects.
        let side_effects =
            !client_side && update_flags & flags::UPDATE_SKIP_BLOCK_ENTITY_SIDEEFFECTS == 0;
        if block_changed && self.block_of(old) == self.b.named.moving_piston {
            // PistonMovingBlockEntity.preRemoveSideEffects -> finalTick; the
            // block is already replaced, so only the entity goes away. The
            // extended base is MovingPistonBlock.destroy's, which only the
            // player-break path calls (player_destroy). A block entity it
            // carried (arismoko/horizon#3184) goes too.
            if let Some(piston) = self.remove_moving_piston(pos) {
                self.land_carried(pos, piston.moved_state, false, side_effects);
            }
        } else if block_changed
            && (self.b.has_flag(old, super::data::state_flags::BLOCK_ENTITY)
                || self.level.has_native_block_entity(old)
                || self.level.has_mod_block_entity(pos))
            && !self.keeps_block_entity(state, old)
        {
            return self.level.remove_block_entity(pos, old, side_effects);
        }
        0
    }
    pub(super) fn run_placement_hooks(
        &mut self,
        pos: BlockPos,
        old: BlockStateId,
        state: BlockStateId,
        update_flags: i32,
        updates: u8,
    ) -> bool {
        let new_block = self.block_of(state);
        let block_changed = self.block_of(old) != new_block;
        let client_side = self.level.is_client_side();
        if !client_side {
            for _ in 0..updates {
                // JukeboxBlockEntity.onSongChanged.
                let block = self.block_of(old);
                self.update_neighbors_at(pos, block);
            }
        }
        let moved = update_flags & flags::UPDATE_MOVE_BY_PISTON != 0;
        if !client_side
            && (block_changed || self.b.block_data(new_block).is(Class::BaseRail))
            && (update_flags & flags::UPDATE_NEIGHBORS != 0 || moved)
        {
            self.sourceless(|sim| sim.affect_neighbors_after_removal(old, pos, moved));
        }
        if self.block_of(self.state(pos)) != new_block {
            return false;
        }
        // LevelChunk.setBlockState runs onPlace on the server only
        // (!level.isClientSide && (flags & 512) == 0): a client's copy of the
        // level takes the state the server sent and waits for the server's
        // block events, so no onPlace tick, neighbour report or sound runs there.
        if !client_side && update_flags & flags::UPDATE_SKIP_ON_PLACE == 0 {
            self.sourceless(|sim| sim.on_place(state, pos, old, moved));
        }
        true
    }
    /// `BlockState.shouldChangedStateKeepBlockEntity(oldState)`: copper chests
    /// and copper golem statues keep theirs across their weathering states.
    fn keeps_block_entity(&self, new: BlockStateId, old: BlockStateId) -> bool {
        let (new, old) = (self.block_of(new), self.block_of(old));
        let tags = &self.b.tags;
        (tags.copper_chests.contains(new) && tags.copper_chests.contains(old))
            || (tags.copper_golem_statues.contains(new) && tags.copper_golem_statues.contains(old))
    }
    /// `MovingPistonBlock.destroy`: a `moving_piston` that goes away takes the
    /// piston base behind it with it when that base is extended (a head that was
    /// still moving over a base that finished extending). An unextended base, or
    /// no piston base at all, stays.
    pub(crate) fn destroy_moving_piston_base(&mut self, pos: BlockPos, state: BlockStateId) {
        let b = self.b;
        let Some(facing) = b.table.dir(state, b.props.facing) else {
            return;
        };
        let base = rel(pos, facing.opposite());
        let base_state = self.state(base);
        if b.data(base_state).is(Class::PistonBase) && b.table.bool(base_state, b.props.extended) {
            self.remove_block(base, false);
        }
    }

    /// `Level.removeBlock`.
    pub fn remove_block(&mut self, pos: BlockPos, moved_by_piston: bool) -> bool {
        let fluid = self.fluid_at(pos);
        let legacy = self.b.legacy_block(fluid);
        let replacement =
            self.level
                .adjust_remove_block(pos, self.state(pos), moved_by_piston, legacy);
        self.set_block(pos, replacement, 3 | if moved_by_piston { 64 } else { 0 })
    }
    /// `Level.destroyBlock(pos, dropResources, null, limit)`.
    pub fn destroy_block(&mut self, pos: BlockPos, drop: bool, limit: i32) -> bool {
        self.destroy_block_with_entity(pos, drop, false, limit)
    }
    /// `Level.destroyBlock(pos, dropResources, entity, limit)`: when `has_entity` is true,
    /// the `minecraft:block_destroy` game event is emitted with the caller's actor rather
    /// than sourceless.
    pub fn destroy_block_with_entity(
        &mut self,
        pos: BlockPos,
        drop: bool,
        has_entity: bool,
        limit: i32,
    ) -> bool {
        let state = self.state(pos);
        if self.b.is_air(state) {
            return false;
        }
        self.destroy_particles(pos, state);
        if drop {
            self.drop_resources(state, pos);
        }
        let fluid = self.fluid_at(pos);
        let legacy = self.b.legacy_block(fluid);
        let destroyed = self.set_block_limit(pos, legacy, 3, limit);
        if destroyed {
            if has_entity {
                self.game_event_state(pos, "minecraft:block_destroy", state);
            } else {
                // `Context.of(null, state)`: a torch that loses its support blames nobody.
                self.sourceless(|sim| sim.game_event_state(pos, "minecraft:block_destroy", state));
            }
        }
        destroyed
    }
    /// `Block.spawnDestroyParticles`: straw beds their own (2014), others the
    /// generic break particles (2001). 26.4 dropped `BaseFireBlock`'s empty
    /// override, so fire and soul fire take the generic ones too.
    pub(crate) fn destroy_particles(&mut self, pos: BlockPos, state: BlockStateId) {
        let data = self.b.data(state);
        if data.is(Class::StrawBed) {
            self.level_event(2014, pos, state.0 as i32);
        } else {
            self.level_event(2001, pos, state.0 as i32);
        }
    }
    pub fn drop_resources(&mut self, state: BlockStateId, pos: BlockPos) {
        // `MovingPistonBlock.getDrops`: a moving piston's loot is the loot of
        // the block it carries.
        // shortcut: the carried block's `spawnAfterBreak` experience comes with
        // it (vanilla spawns it for the moving piston, which gives none);
        // upgrade when a drop harness covers a moving piston.
        let Some(state) =
            super::pistons::dropped_state(self.b, &self.ticks.moving_pistons, state, pos)
        else {
            return;
        };
        if self.level.game_rules().block_drops {
            self.emit(LevelEvent::DropResources { pos, state });
        }
    }
    /// `Block.updateOrDestroy`.
    pub fn update_or_destroy(
        &mut self,
        old: BlockStateId,
        new: BlockStateId,
        pos: BlockPos,
        update_flags: i32,
        limit: i32,
    ) {
        if new != old {
            if self.b.is_air(new) {
                // A client destroys nothing: the server's update removes the
                // block, or it stays a ghost (MC-254385's second piston head).
                if !self.level.is_client_side() {
                    self.destroy_block(
                        pos,
                        update_flags & flags::UPDATE_SUPPRESS_DROPS == 0,
                        limit,
                    );
                }
            } else {
                self.set_block_limit(
                    pos,
                    new,
                    update_flags & !flags::UPDATE_SUPPRESS_DROPS,
                    limit,
                );
            }
        }
    }
    /// `Block.updateFromNeighbourShapes`.
    pub fn update_from_neighbour_shapes(
        &mut self,
        state: BlockStateId,
        pos: BlockPos,
    ) -> BlockStateId {
        let mut new = state;
        for direction in UPDATE_SHAPE_ORDER {
            let neighbour = rel(pos, direction);
            let neighbour_state = self.state(neighbour);
            new = self.update_shape(new, pos, direction, neighbour, neighbour_state);
        }
        new
    }
    /// `BlockStateBase.updateNeighbourShapes`.
    pub fn update_neighbour_shapes(
        &mut self,
        state: BlockStateId,
        pos: BlockPos,
        update_flags: i32,
        limit: i32,
    ) {
        for direction in UPDATE_SHAPE_ORDER {
            let neighbour = rel(pos, direction);
            self.neighbor_shape_changed(
                direction.opposite(),
                neighbour,
                pos,
                state,
                update_flags,
                limit,
            );
        }
    }

    // ---- neighbour updater ----
    // Level's neighbour notifications are no-ops until ServerLevel overrides
    // them. Guard the entry points, not the shared queue: shape updates still run.
    pub fn update_neighbors_at(&mut self, pos: BlockPos, block: BlockId) {
        if self.level.is_client_side() {
            return;
        }
        // Mods are asked here and in the skipping variant, but not in the
        // oriented one.
        if self.level.neighbor_notify(pos, None) {
            return;
        }
        let orientation = self.initial_orientation(None, None);
        self.update_neighbors_at_oriented(pos, block, orientation);
    }
    /// `Level.updateNeighborsAt`: only `ServerLevel` queues the six notifications.
    pub fn update_neighbors_at_oriented(
        &mut self,
        pos: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
    ) {
        if self.level.is_client_side() {
            return;
        }
        self.add_and_run(Update::Multi {
            source: pos,
            block,
            orientation,
            skip: None,
            index: 0,
        });
    }
    pub fn update_neighbors_at_except(&mut self, pos: BlockPos, block: BlockId, skip: Direction) {
        if self.level.is_client_side() {
            return;
        }
        let orientation = self.initial_orientation(None, None);
        self.update_neighbors_at_except_oriented(pos, block, skip, orientation);
    }
    /// `Level.updateNeighborsAtExceptFromFacing`: the server skips one face.
    pub fn update_neighbors_at_except_oriented(
        &mut self,
        pos: BlockPos,
        block: BlockId,
        skip: Direction,
        orientation: Option<Orientation>,
    ) {
        if self.level.is_client_side() {
            return;
        }
        if self.level.neighbor_notify(pos, Some(skip)) {
            return;
        }
        let index = usize::from(UPDATE_ORDER[0] == skip);
        self.add_and_run(Update::Multi {
            source: pos,
            block,
            orientation,
            skip: Some(skip),
            index,
        });
    }
    pub fn neighbor_changed_at(&mut self, pos: BlockPos, block: BlockId) {
        self.neighbor_changed_at_oriented(pos, block, None);
    }
    /// `Level.neighborChanged` with the state read when the update runs.
    pub fn neighbor_changed_at_oriented(
        &mut self,
        pos: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
    ) {
        if self.level.is_client_side() {
            return;
        }
        self.add_and_run(Update::Simple {
            pos,
            block,
            orientation,
        });
    }
    pub fn neighbor_changed_full(
        &mut self,
        state: BlockStateId,
        pos: BlockPos,
        block: BlockId,
        moved: bool,
    ) {
        self.neighbor_changed_full_oriented(state, pos, block, None, moved);
    }
    /// `Level.neighborChanged` with the state supplied by the caller.
    pub fn neighbor_changed_full_oriented(
        &mut self,
        state: BlockStateId,
        pos: BlockPos,
        block: BlockId,
        orientation: Option<Orientation>,
        moved: bool,
    ) {
        if self.level.is_client_side() {
            return;
        }
        self.add_and_run(Update::Full {
            state,
            pos,
            block,
            orientation,
            moved,
        });
    }
    pub fn neighbor_shape_changed(
        &mut self,
        direction: Direction,
        pos: BlockPos,
        neighbor_pos: BlockPos,
        neighbor_state: BlockStateId,
        update_flags: i32,
        limit: i32,
    ) {
        self.add_and_run(Update::Shape {
            direction,
            neighbor_state,
            pos,
            neighbor_pos,
            flags: update_flags,
            limit,
        });
    }
    fn add_and_run(&mut self, update: Update) {
        let updater = &mut self.ticks.updater;
        let running = updater.count > 0;
        let too_many = updater.max >= 0 && updater.count >= updater.max;
        updater.count += 1;
        if !too_many {
            if running {
                updater.added.push(update);
            } else {
                updater.stack.push(update);
            }
        } else if updater.count - 1 == updater.max {
            let pos = update.pos();
            log::error!(
                "Too many chained neighbor updates. Skipping the rest. First skipped position: {}, {}, {}",
                pos.x,
                pos.y,
                pos.z
            );
        }
        if !running {
            self.run_updates();
        }
    }
    fn run_updates(&mut self) {
        loop {
            let updater = &mut self.ticks.updater;
            if updater.stack.is_empty() && updater.added.is_empty() {
                break;
            }
            while let Some(update) = updater.added.pop() {
                updater.stack.push(update);
            }
            while let Some(top) = self.ticks.updater.stack.last_mut() {
                let (step, more) = top.next(self.level);
                self.execute(step);
                if !more {
                    self.ticks.updater.stack.pop();
                    break;
                }
                if !self.ticks.updater.added.is_empty() {
                    break;
                }
            }
        }
        while let Some((pos, old, new)) = self.ticks.updater.notices.pop_front() {
            self.level.observe_block_state_change(pos, old, new);
        }
        let updater = &mut self.ticks.updater;
        updater.stack.clear();
        updater.added.clear();
        updater.count = 0;
    }
    fn execute(&mut self, step: Step) {
        match step {
            Step::Shape {
                direction,
                neighbor_state,
                pos,
                neighbor_pos,
                flags: update_flags,
                limit,
            } => {
                let current = self.state(pos);
                if update_flags & flags::UPDATE_SKIP_SHAPE_UPDATE_ON_WIRE == 0
                    || !self.b.table.is(current, self.b.named.redstone_wire)
                {
                    let new =
                        self.update_shape(current, pos, direction, neighbor_pos, neighbor_state);
                    self.update_or_destroy(current, new, pos, update_flags, limit);
                }
            }
            Step::Neighbor {
                state,
                pos,
                block,
                orientation,
                moved,
            } => {
                let state = state.unwrap_or_else(|| self.state(pos));
                self.neighbor_changed_oriented(state, pos, block, orientation, moved);
            }
        }
    }
    /// `Level.updateNeighbourForOutputSignal`.
    pub fn update_neighbour_for_output_signal(&mut self, pos: BlockPos, block: BlockId) {
        if self.level.is_client_side() {
            return;
        }
        for direction in super::update::HORIZONTAL {
            let mut relative = rel(pos, direction);
            if !self.level.is_loaded(relative) {
                continue;
            }
            let mut state = self.state(relative);
            if self.b.table.is(state, self.b.named.comparator) {
                self.neighbor_changed_full(state, relative, block, false);
            }
            self.level
                .observe_block_entity_neighbor(relative, state, pos);
            if !self.b.table.is(state, self.b.named.comparator)
                && self.is_redstone_conductor(state, relative)
            {
                relative = rel(relative, direction);
                state = self.state(relative);
                if self.b.table.is(state, self.b.named.comparator) {
                    self.neighbor_changed_full(state, relative, block, false);
                }
                if self.level.receives_weak_changes(relative, state) {
                    self.level
                        .observe_block_entity_neighbor(relative, state, pos);
                }
            }
        }
    }
}

impl<L: super::signal_access::SignalAccess + ?Sized> Signals<'_, L> {
    pub fn state(&self, pos: BlockPos) -> BlockStateId {
        self.level.block_state(pos)
    }
}

/// `Sim` reads these through its [`Signals`], so there is one implementation of each.
impl<L: LevelAccess + ?Sized> Sim<'_, L> {
    pub fn state(&self, pos: BlockPos) -> BlockStateId {
        self.signals().state(pos)
    }
}
