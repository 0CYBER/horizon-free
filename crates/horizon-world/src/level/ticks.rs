//! Per-level mutable simulation state: scheduled block and fluid ticks plus the
//! in-flight neighbour-update queue and the random-tick position generator.
use super::{states::BlockId, update::NeighborUpdater};
use crate::fluid::FluidKind;
use horizon_core::fast_hash::FxHashMap;
use horizon_core::{
    position::{BlockPos, ChunkPos},
    ticks::{
        ChunkTicks, LevelTicks, ScheduleResult, ScheduledTick, TickError, TickPriority, TickTypeId,
    },
};

/// Owned by the caller next to its chunk storage. Chunks must be registered
/// with [`Ticks::add_chunk`] before ticks can be scheduled in them, mirroring
/// vanilla's `LevelTicks.allContainers` (scheduling elsewhere is dropped).
pub struct Ticks {
    /// Block ticks keyed by `BlockId` (vanilla Block registry ID).
    pub blocks: LevelTicks,
    /// Fluid ticks keyed by `FluidKind::tick_id`, vanilla's Fluid registry ID for its own.
    pub fluids: LevelTicks,
    sub_tick: i64,
    /// `Level.randValue`, the LCG behind `getBlockRandomPos`.
    pub random_tick_value: i32,
    pub(crate) updater: NeighborUpdater,
    /// `ComparatorBlockEntity.output` per comparator position (block-entity
    /// state owned by the level; persist it with the chunk if desired).
    pub comparator_outputs: FxHashMap<BlockPos, i32>,
    /// `RedstoneTorchBlock.RECENT_TOGGLES` (position, game time).
    pub torch_toggles: Vec<(BlockPos, i64)>,
    /// Moving-piston block entities in ticker order (render and collide
    /// moving blocks from these; see `piston_shape`).
    pub moving_pistons: Vec<(BlockPos, super::pistons::MovingPiston)>,
    /// Position to id hint for `moving_pistons`, see `moving_piston_slot`.
    pub(crate) moving_piston_ids: FxHashMap<BlockPos, u64>,
    /// The pushes this tick's moving-piston block entities asked for: each
    /// piston with the progress it is about to reach, in the order they ticked
    /// (`PistonMovingBlockEntity.tick`'s `moveCollidedEntities` call). The
    /// caller moves entities by these; `Ticks` has no entities of its own.
    pub piston_pushes: Vec<(BlockPos, super::pistons::MovingPiston, f32)>,
    /// `ServerLevel.blockEvents`, run by `Behaviours::run_block_events`.
    /// Changed only through [`Ticks::queue_block_event`], [`Ticks::pop_block_event`]
    /// and [`Ticks::retain_block_events`], which keep `block_event_keys` in step.
    pub block_events: std::collections::VecDeque<super::pistons::BlockEventData>,
    /// The events in `block_events`, for the O(1) dedupe in `queue_block_event`.
    block_event_keys: horizon_core::fast_hash::FxHashSet<super::pistons::BlockEventData>,
    /// `ServerLevel.handlingTick` as a count, not a flag: the level's tick
    /// raises it once and lowers it once, so a tick started inside a tick (a
    /// mod running one from a block event) restores the outer one instead of
    /// clearing it. Read through [`Ticks::is_handling_tick`].
    handling_tick: u32,
    /// Worldgen shape updates collect the ticks they schedule here, for the
    /// proto chunks of their region, instead of scheduling them.
    pub(crate) capture: Option<Vec<CapturedTick>>,
    /// The level's chunk alias: a tick or block event at any alias of a position is kept at the
    /// stored position, with that chunk's ticks.
    alias: horizon_core::chunk_alias::LevelAlias,
    /// Where the level's players stand (x, z), with an alias: a due tick runs at the alias of its
    /// position nearest them, so what it looks for around itself (an entity on a pressure plate)
    /// is where they are, not at the stored position (`in_view`).
    viewers: Vec<[f64; 2]>,
    /// How deep the level is in code vanilla runs with no entity (`onPlace`,
    /// `affectNeighborsAfterRemoval`, `Level.destroyBlock(pos, drop)`,
    /// `TntBlock.prime(level, pos)`): a game event posted there has no source
    /// (`Sim::game_event`).
    pub(crate) sourceless: u32,
    /// Last observed `mods_switched()` count, used by the caller to wake
    /// parked deferred ticks when a mod is switched back on.
    pub last_mods_switched: u64,
}
/// A tick scheduled while `Ticks::capture` is set.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CapturedTick {
    pub kind: CapturedTickKind,
    pub pos: BlockPos,
    pub delay: i32,
}
#[derive(Clone, Copy, Debug)]
pub(crate) enum CapturedTickKind {
    Block(BlockId),
    Fluid(FluidKind),
}
impl Default for Ticks {
    fn default() -> Self {
        Self::new(0)
    }
}
impl Ticks {
    /// `random_tick_seed` seeds `Level.randValue` (vanilla draws it from a
    /// thread-local random at level construction).
    pub fn new(random_tick_seed: i32) -> Self {
        Self {
            blocks: LevelTicks::default(),
            fluids: LevelTicks::default(),
            sub_tick: 0,
            random_tick_value: random_tick_seed,
            updater: NeighborUpdater::default(),
            comparator_outputs: Default::default(),
            torch_toggles: Vec::new(),
            moving_pistons: Vec::new(),
            moving_piston_ids: FxHashMap::default(),
            piston_pushes: Vec::new(),
            block_events: Default::default(),
            block_event_keys: Default::default(),
            handling_tick: 0,
            capture: None,
            alias: Default::default(),
            viewers: Vec::new(),
            sourceless: 0,
            last_mods_switched: 0,
        }
    }
    /// Gives back the room the chunk tables kept from a larger view.
    pub fn shrink_to_fit(&mut self) {
        self.blocks.shrink_to_fit();
        self.fluids.shrink_to_fit();
    }
    /// Gives back room far above what the chunks here now call for.
    pub fn trim(&mut self) {
        self.blocks.trim();
        self.fluids.trim();
    }
    /// Wake parked deferred block and fluid ticks across all loaded chunks.
    pub fn wake_deferred(&mut self) {
        self.blocks.wake_deferred();
        self.fluids.wake_deferred();
    }
    /// Drain chunks whose block or fluid tick queues changed via insert, dequeue, or clear.
    pub fn drain_dirty_chunks(&mut self) -> impl Iterator<Item = ChunkPos> + '_ {
        self.blocks
            .drain_dirty_chunks()
            .chain(self.fluids.drain_dirty_chunks())
    }
    /// `MinecraftServer.getMaxChainedNeighborUpdates`, the limit of this level's
    /// neighbour update chains (`max-chained-neighbor-updates`); negative is no limit.
    pub fn set_max_chained_neighbor_updates(&mut self, max: i32) {
        self.updater.max = max;
    }
    /// `ServerLevel.tick`'s `handlingTick = true` (ServerLevel.java:360): the
    /// level's tick has started, and it stays up until that tick's block
    /// events have run (:412). The only reader is `PistonBaseBlock`
    /// (PistonBaseBlock.java:108, through `isHandlingTick`), so what the span
    /// must cover are the phases that can run a block's neighbour change:
    /// the scheduled block then fluid ticks (`blockTicks.tick`,
    /// `fluidTicks.tick`, :394-396), `ServerChunkCache.tick` (:406, which
    /// random-ticks the ticking chunks and broadcasts the changed blocks) and
    /// `ServerLevel.runBlockEvents` (:409). The entities (:423-453) and the
    /// block entities (:455) tick below :412, outside it — there the flag is
    /// down, as in vanilla, and a moving piston finishing in that pass still
    /// asks for event 1.
    ///
    /// The phases vanilla runs above :394 sit inside its span but before the
    /// bracket here, so they see the flag down: the world border and the
    /// weather (:365-369), the raids (:402), and `tickTime` (:387), whose
    /// scheduled events (:485) run a data pack's function, which can set a
    /// block. A piston that loses its signal from one of them still asks for
    /// event 1 where vanilla asks for 2: a gap left open here, and one that
    /// was open before this flag spanned the block phases at all.
    ///
    /// Raise it once per level tick, not per phase: a piston that loses its
    /// signal in any phase of the span answers `PistonBaseBlock.checkIfExtend`
    /// as vanilla does — event 2 (`TRIGGER_DROP`) for a pushed block still in
    /// flight, not event 1 (`TRIGGER_CONTRACT`).
    pub fn begin_handling_tick(&mut self) {
        self.handling_tick += 1;
    }
    /// `ServerLevel.tick`'s `handlingTick = false` (ServerLevel.java:412),
    /// once the tick's block events have run.
    pub fn end_handling_tick(&mut self) {
        debug_assert!(
            self.handling_tick > 0,
            "end_handling_tick without a begin_handling_tick"
        );
        self.handling_tick = self.handling_tick.saturating_sub(1);
    }
    /// `ServerLevel.isHandlingTick` (ServerLevel.java:647): whether a level
    /// tick is running. `PistonBaseBlock.checkIfExtend` reads it
    /// (PistonBaseBlock.java:108).
    pub fn is_handling_tick(&self) -> bool {
        self.handling_tick > 0
    }
    /// Register a loaded chunk's saved block and fluid ticks. `pos` is the stored chunk
    /// (`ChunkAlias::stored`): ticks are kept, saved and run there.
    pub fn add_chunk(
        &mut self,
        pos: ChunkPos,
        blocks: ChunkTicks,
        fluids: ChunkTicks,
    ) -> Result<(), TickError> {
        self.blocks.add_chunk(pos, blocks)?;
        self.fluids.add_chunk(pos, fluids)
    }
    /// A moving-piston block entity loaded with its chunk, as a new ticker.
    pub fn load_moving_piston(&mut self, pos: BlockPos, piston: super::pistons::MovingPiston) {
        self.add_moving_piston(pos, piston);
    }
    /// Replaces the ticker at `pos` (if any) by `piston`, as a new block entity
    /// with the next id, at the end of the ticker order.
    pub(crate) fn add_moving_piston(
        &mut self,
        pos: BlockPos,
        mut piston: super::pistons::MovingPiston,
    ) {
        let pos = self.stored(pos);
        self.take_moving_piston(pos);
        // The shared ticker sequence: the id also orders this ticker against
        // the other block entities' tickers in `Level.blockEntityTickers`.
        piston.id = horizon_core::ticker_seq::next();
        self.moving_pistons.push((pos, piston));
        self.moving_piston_ids.insert(pos, piston.id);
    }
    /// Removes the ticker at `pos`; the other tickers keep their order.
    pub(crate) fn take_moving_piston(
        &mut self,
        pos: BlockPos,
    ) -> Option<super::pistons::MovingPiston> {
        let pos = self.stored(pos);
        let slot = self.moving_piston_slot(pos)?;
        self.moving_piston_ids.remove(&pos);
        Some(self.moving_pistons.remove(slot).1)
    }
    /// Slot of the ticker at `pos` in `moving_pistons`. Every in-crate writer
    /// appends a new, higher id, so the Vec is sorted by id and the hint finds
    /// the slot by binary search. The hint is trusted only when that slot
    /// holds `pos`; a Vec edited from outside falls back to a scan.
    pub(crate) fn moving_piston_slot(&self, pos: BlockPos) -> Option<usize> {
        let pos = self.stored(pos);
        if let Some(&id) = self.moving_piston_ids.get(&pos)
            && let Ok(slot) = self.moving_pistons.binary_search_by_key(&id, |(_, m)| m.id)
            && self.moving_pistons[slot].0 == pos
        {
            return Some(slot);
        }
        self.moving_pistons.iter().position(|(p, _)| *p == pos)
    }
    /// Whether the ticker `id` is still the one at `pos`.
    pub(crate) fn moving_piston_has(&self, pos: BlockPos, id: u64) -> bool {
        self.moving_piston_slot(pos)
            .is_some_and(|slot| self.moving_pistons[slot].1.id == id)
    }
    /// `ServerLevel.blockEvent`'s dedupe: queue `event` at the back unless the
    /// same event is already queued. Returns whether it was queued.
    pub fn queue_block_event(&mut self, mut event: super::pistons::BlockEventData) -> bool {
        event.pos = self.stored(event.pos);
        if self.block_event_keys.insert(event) {
            self.block_events.push_back(event);
            true
        } else {
            false
        }
    }
    /// Take the front block event off the queue (`ServerLevel.runBlockEvents`).
    pub fn pop_block_event(&mut self) -> Option<super::pistons::BlockEventData> {
        let event = self.block_events.pop_front()?;
        self.block_event_keys.remove(&event);
        Some(event)
    }
    /// Keep only the queued block events `keep` accepts (a test area's clear).
    pub fn retain_block_events(
        &mut self,
        keep: impl FnMut(&super::pistons::BlockEventData) -> bool,
    ) {
        self.block_events.retain(keep);
        self.block_event_keys = self.block_events.iter().copied().collect();
    }
    /// Register a chunk without saved ticks.
    pub fn add_empty_chunk(&mut self, pos: ChunkPos) -> Result<(), TickError> {
        self.add_chunk(pos, ChunkTicks::default(), ChunkTicks::default())
    }
    /// Unregister the stored chunk `pos` (`ChunkAlias::stored`), handing back its ticks.
    pub fn remove_chunk(&mut self, pos: ChunkPos) -> (Option<ChunkTicks>, Option<ChunkTicks>) {
        (self.blocks.remove_chunk(pos), self.fluids.remove_chunk(pos))
    }
    /// The level's chunk alias these ticks keep their positions by.
    pub fn alias(&self) -> &horizon_core::chunk_alias::LevelAlias {
        &self.alias
    }
    /// Give these ticks their level's chunk alias (`World::set_alias`). Block events queued
    /// before it (a mod's level-load handler) are moved to their stored positions, and those that
    /// now name one event are merged, as `ServerLevel.blockEvent` merges equal ones.
    pub fn set_alias(&mut self, alias: horizon_core::chunk_alias::LevelAlias) {
        self.alias = alias;
        if self.block_events.is_empty() {
            return;
        }
        let queued = std::mem::take(&mut self.block_events);
        self.block_event_keys.clear();
        for event in queued {
            self.queue_block_event(event);
        }
    }
    /// Where the level's players stand (`viewers`).
    pub fn set_viewers(&mut self, at: impl IntoIterator<Item = [f64; 2]>) {
        self.viewers.clear();
        self.viewers.extend(at);
    }
    /// `pos` at its alias nearest the nearest player: itself, without an alias.
    pub fn in_view(&self, mut pos: BlockPos) -> BlockPos {
        (pos.x, pos.z) = self.alias.nearest_block(pos.x, pos.z, &self.viewers);
        pos
    }
    /// The stored position `pos` names: itself, without an alias. Every alias of a position
    /// shares its ticks, block events, moving pistons and comparator output.
    #[inline(always)]
    pub(crate) fn stored(&self, mut pos: BlockPos) -> BlockPos {
        (pos.x, pos.z) = self.alias.block(pos.x, pos.z);
        pos
    }
    /// Each region's chunks' ticks moved into a `Ticks` of its own, for the region's block ticks on a thread of
    /// its own. Each region counts sub-ticks in a range of its own, so nothing it makes
    /// clashes with another's (`first`: the number of the first, when only a later region is lent);
    /// `seeds` give each its own random tick draws. Moving-piston ids come from the shared ticker
    /// sequence (see `add_moving_piston`), so they need no range. [`Ticks::take_back`] returns it all.
    pub fn lend(&mut self, chunks: &[Vec<ChunkPos>], seeds: &[i32], first: usize) -> Vec<Ticks> {
        let mut region_of: horizon_core::fast_hash::FxHashMap<(i32, i32), usize> =
            Default::default();
        let mut out: Vec<Ticks> = chunks
            .iter()
            .enumerate()
            .map(|(r, keys)| {
                let band = ((first + r) as i64 + 1) << 40;
                let mut t =
                    Ticks::new(seeds.get(r).copied().unwrap_or(r as i32) ^ self.random_tick_value);
                t.sub_tick = self.sub_tick.wrapping_add(band);
                // The region's ticks keep their positions by the level's alias, as these do.
                t.alias = self.alias.clone();
                for &pos in keys {
                    region_of.insert((pos.x, pos.z), r);
                    if let Some(ticks) = self.blocks.remove_chunk(pos) {
                        let _ = t.blocks.add_chunk(pos, ticks);
                    }
                    if let Some(ticks) = self.fluids.remove_chunk(pos) {
                        let _ = t.fluids.add_chunk(pos, ticks);
                    }
                }
                t
            })
            .collect();
        let of = |p: &BlockPos| region_of.get(&(p.x >> 4, p.z >> 4)).copied();
        for (pos, output) in self.comparator_outputs.extract_if(|p, _| of(p).is_some()) {
            out[of(&pos).expect("extracted for its region")]
                .comparator_outputs
                .insert(pos, output);
        }
        for (pos, time) in self.torch_toggles.extract_if(.., |(p, _)| of(p).is_some()) {
            out[of(&pos).expect("extracted for its region")]
                .torch_toggles
                .push((pos, time));
        }
        // Moving pistons and queued block events at the region's blocks go with it, in their order: the server's
        // tick would find their chunks gone, and the blocks they move or the events they carry would be lost.
        for (pos, piston) in std::mem::take(&mut self.moving_pistons) {
            match of(&pos) {
                Some(r) => {
                    self.moving_piston_ids.remove(&pos);
                    out[r].moving_piston_ids.insert(pos, piston.id);
                    out[r].moving_pistons.push((pos, piston));
                }
                None => self.moving_pistons.push((pos, piston)),
            }
        }
        for event in std::mem::take(&mut self.block_events) {
            match of(&event.pos) {
                Some(r) => {
                    self.block_event_keys.remove(&event);
                    out[r].queue_block_event(event);
                }
                None => self.block_events.push_back(event),
            }
        }
        out
    }
    /// A region's ticks from [`Ticks::lend`] back, with what they scheduled and queued (block events, piston
    /// pushes, new moving pistons) after this one's. `chunks` are the ones it was lent.
    pub fn take_back(&mut self, mut region: Ticks, chunks: &[ChunkPos]) {
        for &pos in chunks {
            if let Some(ticks) = region.blocks.remove_chunk(pos) {
                let _ = self.blocks.add_chunk(pos, ticks);
            }
            if let Some(ticks) = region.fluids.remove_chunk(pos) {
                let _ = self.fluids.add_chunk(pos, ticks);
            }
        }
        self.sub_tick = self.sub_tick.max(region.sub_tick & ((1 << 40) - 1));
        self.comparator_outputs.extend(region.comparator_outputs);
        self.torch_toggles.extend(region.torch_toggles);
        for (pos, piston) in region.moving_pistons {
            self.moving_piston_ids.insert(pos, piston.id);
            self.moving_pistons.push((pos, piston));
        }
        self.piston_pushes.extend(region.piston_pushes);
        for event in region.block_events {
            self.queue_block_event(event);
        }
    }
    /// `ServerLevel.nextSubTickCount`, shared by block and fluid ticks.
    pub fn next_sub_tick(&mut self) -> i64 {
        let value = self.sub_tick;
        self.sub_tick = self.sub_tick.wrapping_add(1);
        value
    }
    pub fn schedule_block(
        &mut self,
        game_time: i64,
        pos: BlockPos,
        block: BlockId,
        delay: i32,
        priority: TickPriority,
    ) -> ScheduleResult {
        let pos = self.stored(pos);
        if let Some(captured) = &mut self.capture {
            captured.push(CapturedTick {
                kind: CapturedTickKind::Block(block),
                pos,
                delay,
            });
            return ScheduleResult::Added;
        }
        let tick = ScheduledTick {
            kind: TickTypeId(u32::from(block.0)),
            pos,
            trigger_tick: game_time.wrapping_add(i64::from(delay)),
            priority,
            sub_tick_order: self.next_sub_tick(),
        };
        self.blocks.schedule(tick)
    }
    pub fn schedule_fluid(
        &mut self,
        game_time: i64,
        pos: BlockPos,
        fluid: FluidKind,
        delay: i32,
    ) -> ScheduleResult {
        self.schedule_fluid_priority(game_time, pos, fluid, delay, TickPriority::Normal)
    }
    /// [`Self::schedule_fluid`] at a saved tick's own priority.
    pub fn schedule_fluid_priority(
        &mut self,
        game_time: i64,
        pos: BlockPos,
        fluid: FluidKind,
        delay: i32,
        priority: TickPriority,
    ) -> ScheduleResult {
        let pos = self.stored(pos);
        if let Some(captured) = &mut self.capture {
            captured.push(CapturedTick {
                kind: CapturedTickKind::Fluid(fluid),
                pos,
                delay,
            });
            return ScheduleResult::Added;
        }
        let tick = ScheduledTick {
            kind: TickTypeId(fluid.tick_type_id()),
            pos,
            trigger_tick: game_time.wrapping_add(i64::from(delay)),
            priority,
            sub_tick_order: self.next_sub_tick(),
        };
        self.fluids.schedule(tick)
    }
    pub fn has_block_tick(&self, pos: BlockPos, block: BlockId) -> bool {
        let pos = self.stored(pos);
        self.blocks
            .has_scheduled(pos, TickTypeId(u32::from(block.0)))
    }
    /// Whether the stored chunk `pos` still holds unpacked saved block or fluid ticks.
    pub fn has_pending(&self, pos: ChunkPos) -> bool {
        self.blocks.has_pending(pos) || self.fluids.has_pending(pos)
    }
    pub fn will_block_tick_this_tick(&mut self, pos: BlockPos, block: BlockId) -> bool {
        let pos = self.stored(pos);
        self.blocks
            .will_tick_this_tick(pos, TickTypeId(u32::from(block.0)))
    }
    /// `Level.getBlockRandomPos`.
    pub fn block_random_pos(&mut self, x: i32, y: i32, z: i32, y_mask: i32) -> BlockPos {
        self.random_tick_value = self
            .random_tick_value
            .wrapping_mul(3)
            .wrapping_add(1_013_904_223);
        let value = self.random_tick_value >> 2;
        BlockPos::new(
            x + (value & 15),
            y + ((value >> 16) & y_mask),
            z + ((value >> 8) & 15),
        )
    }
}

#[cfg(test)]
mod block_event_queue_tests {
    use super::Ticks;
    use crate::level::{pistons::BlockEventData, states::BlockId};
    use horizon_core::position::BlockPos;

    fn event(i: i32) -> BlockEventData {
        BlockEventData {
            pos: BlockPos::new(i % 37, i % 11, i / 37),
            block: BlockId((i % 5) as u16),
            param_a: i % 3,
            param_b: 0,
            note_override: None,
        }
    }

    /// The queue must behave like the old `Vec` (`contains` + `push`,
    /// `remove(0)`) under pushes, duplicates, pops with re-queues during a
    /// run, deferred events put back after the run, and retains.
    #[test]
    fn queue_matches_the_vec_model() {
        let mut ticks = Ticks::new(0);
        let mut model: Vec<BlockEventData> = Vec::new();
        let mut rng = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        for round in 0..300 {
            for _ in 0..next() % 40 {
                let e = event((next() % 300) as i32);
                let queued = !model.contains(&e);
                if queued {
                    model.push(e);
                }
                assert_eq!(ticks.queue_block_event(e), queued, "round {round}");
            }
            let mut deferred = Vec::new();
            while !model.is_empty() {
                let old = model.remove(0);
                assert_eq!(ticks.pop_block_event(), Some(old), "round {round}");
                match next() % 6 {
                    0 => deferred.push(old),
                    1 => {
                        // Re-queued during its own run: goes to the back.
                        let queued = !model.contains(&old);
                        if queued {
                            model.push(old);
                        }
                        assert_eq!(ticks.queue_block_event(old), queued);
                    }
                    _ => {}
                }
            }
            for e in deferred {
                let queued = !model.contains(&e);
                if queued {
                    model.push(e);
                }
                assert_eq!(ticks.queue_block_event(e), queued, "reschedule");
            }
            if round % 17 == 0 {
                model.retain(|e| e.pos.x % 2 == 0);
                ticks.retain_block_events(|e| e.pos.x % 2 == 0);
            }
            assert!(ticks.block_events.iter().eq(model.iter()), "round {round}");
        }
        while !model.is_empty() {
            assert_eq!(ticks.pop_block_event(), Some(model.remove(0)));
        }
        assert_eq!(ticks.pop_block_event(), None);
    }

    /// Events queued at a lent chunk's blocks go to its region and come back in order; the others stay.
    #[test]
    fn lent_chunks_take_their_block_events_and_return_them() {
        use horizon_core::position::ChunkPos;
        let at = |x: i32, i: i32| BlockEventData {
            pos: BlockPos::new(x, 64, 0),
            block: BlockId(1),
            param_a: i,
            param_b: 0,
            note_override: None,
        };
        let mut ticks = Ticks::new(0);
        for e in [at(1, 0), at(40, 1), at(2, 2), at(41, 3)] {
            assert!(ticks.queue_block_event(e));
        }
        let chunks = vec![vec![ChunkPos::new(0, 0)]];
        let mut lent = ticks.lend(&chunks, &[1], 0);
        assert_eq!(
            ticks.block_events.iter().copied().collect::<Vec<_>>(),
            [at(40, 1), at(41, 3)]
        );
        assert_eq!(
            lent[0].block_events.iter().copied().collect::<Vec<_>>(),
            [at(1, 0), at(2, 2)]
        );
        ticks.take_back(lent.remove(0), &chunks[0]);
        assert_eq!(ticks.block_events.len(), 4);
        assert!(
            !ticks.queue_block_event(at(1, 0)),
            "the dedupe set has them again"
        );
    }

    #[test]
    fn distinct_events_pop_in_queue_order() {
        let mut ticks = Ticks::new(0);
        for i in 0..5000 {
            assert!(ticks.queue_block_event(event(i)));
        }
        assert!(!ticks.queue_block_event(event(4999)), "duplicate dropped");
        assert_eq!(ticks.block_events.len(), 5000);
        for i in 0..5000 {
            assert_eq!(ticks.pop_block_event(), Some(event(i)));
        }
        assert_eq!(ticks.pop_block_event(), None);
        assert!(
            ticks.queue_block_event(event(0)),
            "popped events queue again"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{BlockId, TickPriority, Ticks};
    use crate::{level::pistons::MovingPiston, registry::BlockStateId};
    use horizon_core::{geometry::Direction, position::BlockPos};

    fn piston(progress: f32) -> MovingPiston {
        MovingPiston {
            moved_state: BlockStateId(1),
            direction: Direction::East,
            extending: true,
            source: false,
            progress,
            progress_o: 0.0,
            last_ticked: 0,
            death_ticks: 0,
            id: 0,
        }
    }

    fn at(i: i32) -> BlockPos {
        BlockPos::new(i, 64, -i)
    }

    /// The linear scan the index replaces: the answer must always match it.
    fn scan(ticks: &Ticks, pos: BlockPos) -> Option<usize> {
        ticks.moving_pistons.iter().position(|(p, _)| *p == pos)
    }

    fn assert_index_matches_scan(ticks: &Ticks) {
        for i in 0..1000 {
            assert_eq!(
                ticks.moving_piston_slot(at(i)),
                scan(ticks, at(i)),
                "pos {i}"
            );
        }
    }

    use horizon_core::chunk_alias::RepeatX;

    /// On an aliased level a moving piston added at one alias of a position is found and removed
    /// at another: added at x 3 on a 64-block repeat, taken at x 67.
    #[test]
    fn a_moving_piston_is_one_ticker_at_every_alias() {
        let mut ticks = Ticks::new(0);
        ticks.set_alias(horizon_core::chunk_alias::LevelAlias::new(Some(
            std::sync::Arc::new(RepeatX(4)),
        )));
        ticks.add_moving_piston(BlockPos::new(3, 5, 1), piston(0.5));
        assert!(ticks.moving_piston_slot(BlockPos::new(-61, 5, 1)).is_some());
        assert!(ticks.take_moving_piston(BlockPos::new(67, 5, 1)).is_some());
        assert!(ticks.moving_pistons.is_empty());
        assert_eq!(
            ticks.stored(BlockPos::new(67, 5, 1)),
            BlockPos::new(3, 5, 1)
        );
    }

    /// Block events a level-load handler queued before the level's alias reached its ticks move
    /// to their stored positions when it does: two that name one block run once.
    #[test]
    fn block_events_queued_before_the_alias_merge_at_their_stored_position() {
        let mut ticks = Ticks::new(0);
        let event = |x| super::super::pistons::BlockEventData {
            pos: BlockPos::new(x, 5, 1),
            block: super::super::states::BlockId(0),
            param_a: 1,
            param_b: 2,
            note_override: None,
        };
        assert!(ticks.queue_block_event(event(3)));
        assert!(ticks.queue_block_event(event(67)));
        ticks.set_alias(horizon_core::chunk_alias::LevelAlias::new(Some(
            std::sync::Arc::new(RepeatX(4)),
        )));
        assert_eq!(ticks.block_events.len(), 1);
        assert_eq!(
            ticks.pop_block_event().map(|e| e.pos),
            Some(BlockPos::new(3, 5, 1))
        );
    }

    /// On an aliased level a tick or block event scheduled at any alias of a position is the one
    /// stored there: scheduled at x 67 on a 64-block repeat, it is found at x 3 and at x -61.
    #[test]
    fn ticks_and_block_events_are_kept_at_the_stored_position() {
        let mut ticks = Ticks::new(0);
        ticks.set_alias(horizon_core::chunk_alias::LevelAlias::new(Some(
            std::sync::Arc::new(RepeatX(4)),
        )));
        // Only stored chunk 0 is loaded: x 67 is in chunk 4, its alias.
        ticks
            .add_chunk(
                horizon_core::position::ChunkPos { x: 0, z: 0 },
                Default::default(),
                Default::default(),
            )
            .unwrap();
        let block = BlockId(7);
        let scheduled =
            ticks.schedule_block(0, BlockPos::new(67, 5, 1), block, 2, TickPriority::Normal);
        assert_eq!(scheduled, horizon_core::ticks::ScheduleResult::Added);
        assert!(ticks.has_block_tick(BlockPos::new(3, 5, 1), block));
        assert!(ticks.has_block_tick(BlockPos::new(-61, 5, 1), block));
        assert!(!ticks.has_block_tick(BlockPos::new(4, 5, 1), block));
    }

    /// A due tick runs at the alias of its position nearest the nearest player: a pressure plate
    /// stored at x 70 checks for entities at x 1094 while its player stands at x 1100.
    #[test]
    fn a_due_tick_runs_at_the_alias_nearest_the_players() {
        let mut ticks = Ticks::new(0);
        let plate = BlockPos::new(70, 5, 1);
        ticks.set_viewers([[1100.0, 0.0]]);
        assert_eq!(ticks.in_view(plate), plate, "no alias: where it is");
        ticks.set_alias(horizon_core::chunk_alias::LevelAlias::new(Some(
            std::sync::Arc::new(RepeatX(64)),
        )));
        assert_eq!(ticks.in_view(plate), BlockPos::new(1094, 5, 1));
        ticks.set_viewers([[-900.0, 0.0], [90.0, 0.0]]);
        assert_eq!(ticks.in_view(plate), plate);
    }

    #[test]
    fn moving_piston_index_matches_a_scan_through_writes_and_external_edits() {
        let mut ticks = Ticks::default();
        for i in 0..500 {
            ticks.load_moving_piston(at(i), piston(0.5));
        }
        for i in (0..500).step_by(3) {
            ticks.add_moving_piston(at(i), piston(0.0));
        }
        for i in (0..500).step_by(7) {
            assert!(ticks.take_moving_piston(at(i)).is_some());
        }
        assert_index_matches_scan(&ticks);
        assert!(ticks.take_moving_piston(at(999)).is_none());
        // Tickers stay in ascending id order, the order the tick loop walks.
        assert!(
            ticks
                .moving_pistons
                .windows(2)
                .all(|w| w[0].1.id < w[1].1.id)
        );

        // Edits from outside the index (a direct push, a reversed Vec) must
        // still resolve to the scan's answer.
        ticks.moving_pistons.push((at(900), piston(0.0)));
        assert_index_matches_scan(&ticks);
        ticks.moving_pistons.reverse();
        assert_index_matches_scan(&ticks);
        assert!(ticks.moving_piston_has(at(900), 0));
        let id = ticks.moving_pistons[scan(&ticks, at(2)).unwrap()].1.id;
        assert!(ticks.moving_piston_has(at(2), id));
        assert!(!ticks.moving_piston_has(at(2), id + 1));
    }

    /// A moving piston's id comes from the shared ticker sequence, so it
    /// orders against ticker requests made between two pistons' starts,
    /// across `Ticks` stores too.
    #[test]
    fn moving_piston_ids_rise_across_stores() {
        let mut first = Ticks::default();
        let mut second = Ticks::default();
        first.load_moving_piston(at(1), piston(0.0));
        let between = horizon_core::ticker_seq::next();
        second.load_moving_piston(at(2), piston(0.0));
        first.load_moving_piston(at(3), piston(0.0));
        let ids = [
            first.moving_pistons[0].1.id,
            second.moving_pistons[0].1.id,
            first.moving_pistons[1].1.id,
        ];
        assert!(ids[0] > 0 && ids[0] < between && between < ids[1] && ids[1] < ids[2]);
    }
}

#[cfg(test)]
mod region_tests {
    use super::*;

    /// Ticks lent to two regions, one tick added in each, all back where they were.
    #[test]
    fn lent_ticks_come_back_with_what_the_regions_scheduled() {
        let mut ticks = Ticks::new(7);
        let (a, b, c) = (
            ChunkPos::new(0, 0),
            ChunkPos::new(40, 0),
            ChunkPos::new(-40, 3),
        );
        for pos in [a, b, c] {
            ticks.add_empty_chunk(pos).unwrap();
        }
        ticks.schedule_block(
            0,
            BlockPos::new(1, 64, 1),
            BlockId(5),
            10,
            TickPriority::Normal,
        );
        ticks.schedule_block(
            0,
            BlockPos::new(641, 64, 1),
            BlockId(5),
            10,
            TickPriority::Normal,
        );
        ticks.schedule_fluid(0, BlockPos::new(-639, 64, 49), FluidKind::Water, 5);
        let regions = vec![vec![a], vec![b]];
        let mut lent = ticks.lend(&regions, &[1, 2], 0);
        // Only the chunk no region holds stays.
        assert_eq!(ticks.blocks.count() + ticks.fluids.count(), 1);
        assert_eq!(lent[0].blocks.count(), 1);
        lent[0].schedule_block(
            0,
            BlockPos::new(2, 64, 2),
            BlockId(6),
            3,
            TickPriority::Normal,
        );
        lent[1].schedule_block(
            0,
            BlockPos::new(642, 64, 2),
            BlockId(6),
            3,
            TickPriority::Normal,
        );
        for (r, region) in lent.into_iter().enumerate() {
            ticks.take_back(region, &regions[r]);
        }
        assert_eq!(ticks.blocks.count(), 4);
        assert_eq!(ticks.fluids.count(), 1);
        assert!(
            ticks
                .blocks
                .has_scheduled(BlockPos::new(642, 64, 2), TickTypeId(6))
        );
    }

    #[test]
    fn has_pending_tracks_block_and_fluid_ticks_across_lend_and_unpack() {
        use crate::fluid::FluidKind;
        use horizon_core::{
            position::ChunkPos,
            ticks::{ChunkTicks, SavedTick, TickTypeId},
        };
        let block_chunk = ChunkPos::new(1, 0);
        let fluid_chunk = ChunkPos::new(2, 0);
        let empty_chunk = ChunkPos::new(3, 0);
        let saved_block = SavedTick {
            kind: TickTypeId(4),
            pos: BlockPos::new(17, 64, 2),
            delay: 1,
            priority: TickPriority::Normal,
        };
        let saved_fluid = SavedTick {
            kind: TickTypeId(FluidKind::Water.tick_type_id()),
            pos: BlockPos::new(34, 64, 2),
            delay: 2,
            priority: TickPriority::Normal,
        };

        let mut ticks = Ticks::new(0);
        ticks
            .add_chunk(
                block_chunk,
                ChunkTicks::from_saved(vec![saved_block]),
                ChunkTicks::default(),
            )
            .unwrap();
        ticks
            .add_chunk(
                fluid_chunk,
                ChunkTicks::default(),
                ChunkTicks::from_saved(vec![saved_fluid]),
            )
            .unwrap();
        ticks.add_empty_chunk(empty_chunk).unwrap();

        assert!(ticks.has_pending(block_chunk));
        assert!(ticks.has_pending(fluid_chunk));
        assert!(!ticks.has_pending(empty_chunk));

        let region_chunks = vec![vec![block_chunk, fluid_chunk, empty_chunk]];
        let mut lent = ticks.lend(&region_chunks, &[1], 0);
        assert!(!ticks.has_pending(block_chunk));
        assert!(!ticks.has_pending(fluid_chunk));
        assert!(lent[0].has_pending(block_chunk));
        assert!(lent[0].has_pending(fluid_chunk));
        assert!(!lent[0].has_pending(empty_chunk));

        lent[0].blocks.unpack_chunk(block_chunk, 10);
        assert!(!lent[0].has_pending(block_chunk));
        assert!(lent[0].has_pending(fluid_chunk));

        ticks.take_back(lent.remove(0), &region_chunks[0]);
        assert!(!ticks.has_pending(block_chunk));
        assert!(ticks.has_pending(fluid_chunk));

        ticks.fluids.unpack_chunk(fluid_chunk, 20);
        assert!(!ticks.has_pending(fluid_chunk));
    }
}
