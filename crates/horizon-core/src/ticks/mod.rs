//! Scheduled block/fluid tick machinery for Java Edition 26.3. Type IDs identify
//! registry-owned types; each block/fluid registry uses its own LevelTicks.
mod generation;
pub use generation::{
    ProtoChunkTicks, TickContainerAccess, WorldGenTickAccess, WorldGenTickContainers,
};
mod heap;
mod index;
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::position::{BlockPos, ChunkPos};
use heap::Heap;
use index::DeadlineIndex;
use std::{borrow::Cow, cmp::Ordering, collections::VecDeque, sync::OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TickTypeId(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(i8)]
pub enum TickPriority {
    ExtremelyHigh = -3,
    VeryHigh = -2,
    High = -1,
    #[default]
    Normal = 0,
    Low = 1,
    VeryLow = 2,
    ExtremelyLow = 3,
}
impl TickPriority {
    pub const fn by_value(value: i32) -> Self {
        match value {
            i32::MIN..=-3 => Self::ExtremelyHigh,
            -2 => Self::VeryHigh,
            -1 => Self::High,
            0 => Self::Normal,
            1 => Self::Low,
            2 => Self::VeryLow,
            3..=i32::MAX => Self::ExtremelyLow,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduledTick {
    pub kind: TickTypeId,
    pub pos: BlockPos,
    pub trigger_tick: i64,
    pub priority: TickPriority,
    pub sub_tick_order: i64,
}
impl ScheduledTick {
    pub fn drain_cmp(self, other: Self) -> Ordering {
        self.trigger_tick
            .cmp(&other.trigger_tick)
            .then_with(|| self.intra_cmp(other))
    }
    pub fn intra_cmp(self, other: Self) -> Ordering {
        self.intra_key().cmp(&other.intra_key())
    }
    fn intra_key(self) -> (TickPriority, i64) {
        (self.priority, self.sub_tick_order)
    }
    pub fn saved(self, game_time: i64) -> SavedTick {
        SavedTick {
            kind: self.kind,
            pos: self.pos,
            delay: self.trigger_tick.wrapping_sub(game_time) as i32,
            priority: self.priority,
        }
    }
    fn key(self) -> (TickTypeId, BlockPos) {
        (self.kind, self.pos)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavedTick {
    pub kind: TickTypeId,
    pub pos: BlockPos,
    pub delay: i32,
    pub priority: TickPriority,
}
impl SavedTick {
    pub fn unpack(self, game_time: i64, sub_tick_order: i64) -> ScheduledTick {
        ScheduledTick {
            kind: self.kind,
            pos: self.pos,
            trigger_tick: game_time.wrapping_add(i64::from(self.delay)),
            priority: self.priority,
            sub_tick_order,
        }
    }
}

/// The unpack of saved ticks whose queue is not built yet.
#[derive(Clone, Copy, Debug)]
struct Unbuilt {
    time: i64,
    /// What the queue's head will be.
    head: ScheduledTick,
    /// Nonzero only after the first poll proved the list is already
    /// in drain order. Keep this prefix to reproduce heap traversal and
    /// removals of duplicate position keys.
    consumed: usize,
}

impl Unbuilt {
    /// Heap array order is observable. Reconstruct the same heap, including
    /// the pops already served from the saved list, before exposing or editing it.
    fn queue(&self, pending: &[SavedTick]) -> Heap<ScheduledTick> {
        if self.consumed == 0 {
            return queue_of(pending, self.time);
        }
        // An ordered insertion never sifts up. Replay the removals on ranks,
        // which compare identically, then unpack just the surviving ticks.
        let size = pending.len() as i32;
        let mut heap = Heap {
            values: (0..size).collect(),
        };
        for _ in 0..self.consumed {
            heap.pop(|a, b| a.cmp(&b));
        }
        Heap {
            values: heap
                .values
                .into_iter()
                .map(|i| pending[i as usize].unpack(self.time, i64::from(i - size)))
                .collect(),
        }
    }
}

/// The ticks of one chunk. Most loaded chunks are beyond the simulation distance and never run
/// theirs, so the queue and the position set are built on first need: until then the ticks stay
/// in their saved form, 24 bytes each.
#[derive(Clone, Debug, Default)]
pub struct ChunkTicks {
    queue: Heap<ScheduledTick>,
    /// Original saved list, before unpacking or while `unbuilt` keeps the cursor.
    pending: Option<Vec<SavedTick>>,
    unbuilt: Option<Box<Unbuilt>>,
    deferred: Vec<ScheduledTick>,
    /// Unset while every tick is in `pending`, or there is none.
    positions: OnceLock<FxHashSet<(TickTypeId, BlockPos)>>,
    /// Head of this chunk's deferred-removal list in the owning level's
    /// arena, as a 1-based index (`0` = none). Set only by `poll_collected`
    /// during a `begin_tick` collection and reset to `0` before it returns,
    /// so it is `0` whenever the chunk is observed or mutated elsewhere.
    polled_head: u32,
}
/// The entries unpacking `pending` at `game_time` queues, in list order.
fn unpacked(pending: &[SavedTick], game_time: i64) -> impl Iterator<Item = ScheduledTick> + '_ {
    let first = (pending.len() as i32).wrapping_neg() as i64;
    pending
        .iter()
        .enumerate()
        .map(move |(i, saved)| saved.unpack(game_time, first.wrapping_add(i as i64)))
}
fn queue_of(pending: &[SavedTick], game_time: i64) -> Heap<ScheduledTick> {
    let mut queue = Heap {
        values: Vec::with_capacity(pending.len()),
    };
    // Vanilla does not deduplicate a saved list during unpack.
    for tick in unpacked(pending, game_time) {
        queue.push(tick, ScheduledTick::drain_cmp);
    }
    queue
}
impl ChunkTicks {
    pub fn from_saved(ticks: Vec<SavedTick>) -> Self {
        Self {
            pending: Some(ticks),
            ..Self::default()
        }
    }
    fn saved_positions(&self) -> FxHashSet<(TickTypeId, BlockPos)> {
        let saved = self.pending.as_deref().unwrap_or_default();
        let mut keys: FxHashSet<_> = self
            .remaining_saved()
            .iter()
            .map(|t| (t.kind, t.pos))
            .collect();
        // A saved queue can repeat a position. The first removal clears
        // its membership even if another copy still awaits dispatch.
        if let Some(run) = &self.unbuilt {
            for t in &saved[..run.consumed] {
                keys.remove(&(t.kind, t.pos));
            }
        }
        keys
    }
    fn positions(&self) -> &FxHashSet<(TickTypeId, BlockPos)> {
        self.positions.get_or_init(|| self.saved_positions())
    }
    fn positions_mut(&mut self) -> &mut FxHashSet<(TickTypeId, BlockPos)> {
        if self.positions.get().is_none() {
            self.positions = OnceLock::from(self.saved_positions());
        }
        self.positions.get_mut().expect("just set")
    }
    /// Queue the unpacked ticks, before anything changes the queue.
    fn build(&mut self) {
        if self.unbuilt.is_none() {
            return;
        }
        self.positions_mut();
        let unbuilt = self.unbuilt.take().unwrap();
        let pending = self.pending.take().unwrap_or_default();
        self.queue = unbuilt.queue(&pending);
    }
    pub fn peek(&self) -> Option<ScheduledTick> {
        match &self.unbuilt {
            Some(unbuilt) => Some(unbuilt.head),
            None => self.queue.peek(),
        }
    }
    pub fn poll(&mut self) -> Option<ScheduledTick> {
        self.build();
        let tick = self.queue.pop(ScheduledTick::drain_cmp)?;
        self.positions_mut().remove(&tick.key());
        self.trim();
        Some(tick)
    }
    /// Poll during `LevelTicks::begin_tick` collection, deferring the
    /// `positions` removal: nothing observes the set between the first poll
    /// and the end of collection. A saved queue without an index records
    /// removals by advancing its cursor. For an existing set the level
    /// records the keys in its arena and settles them before dispatch.
    fn poll_collected(&mut self) -> Option<ScheduledTick> {
        if let Some(run) = &mut self.unbuilt
            && let Some(saved) = self.pending.as_deref()
            && (run.consumed != 0 || Self::in_order(saved, run.time))
        {
            let tick = run.head;
            run.consumed += 1;
            if let Some(next) = saved.get(run.consumed) {
                run.head = next.unpack(run.time, tick.sub_tick_order + 1);
            } else {
                self.pending = None;
                self.unbuilt = None;
                self.positions = OnceLock::new();
            }
            return Some(tick);
        }
        self.build();
        let tick = self.queue.pop(ScheduledTick::drain_cmp)?;
        self.trim();
        Some(tick)
    }
    // Unpacking numbers the saved entries in order, so equal times and
    // priorities have strictly increasing sub-tick order. Test once, on
    // the first actual collection, never on chunks outside simulation.
    fn in_order(saved: &[SavedTick], time: i64) -> bool {
        (16..=i32::MAX as usize).contains(&saved.len())
            && unpacked(saved, time).is_sorted_by(|a, b| a.drain_cmp(*b).is_le())
    }
    /// Reclaim excess `positions` capacity after settlement removed the
    /// polled keys. `trim` cannot do this during collection, when the
    /// polled keys are still in the set, and by settlement the queue may
    /// already have shrunk below `trim`'s threshold, so a partially
    /// drained chunk would otherwise keep its peak allocation until a
    /// later mutation.
    fn trim_positions(&mut self) {
        let Some(positions) = self.positions.get_mut() else {
            return;
        };
        let len = positions.len();
        if len == 0 {
            self.positions = OnceLock::new();
        } else if positions.capacity() >= 64 && len * 4 < positions.capacity() {
            positions.shrink_to(len * 2);
        }
    }
    /// The queue and its position set give back what they no longer use: generation schedules thousands of
    /// ticks in a new chunk, and once they ran both kept their peak capacity for as long as the chunk stayed
    /// loaded. Shrinking keeps the queue's order.
    fn trim(&mut self) {
        // The position set also holds the saved and deferred ticks not queued/woken yet.
        if self.pending.as_ref().is_some_and(|p| !p.is_empty()) || !self.deferred.is_empty() {
            return;
        }
        let len = self.queue.values.len();
        if len == 0 {
            if self.queue.values.capacity() > 0 {
                self.queue.values = Vec::new();
                self.positions = OnceLock::new();
            }
        } else if self.queue.values.capacity() >= 64 && len * 4 < self.queue.values.capacity() {
            self.queue.values.shrink_to(len * 2);
            self.positions_mut().shrink_to(len * 2);
        }
    }
    /// First schedule wins for a type/position, irrespective of timing/priority.
    pub fn schedule(&mut self, tick: ScheduledTick) -> bool {
        if !self.positions_mut().insert(tick.key()) {
            return false;
        }
        self.build();
        self.queue.push(tick, ScheduledTick::drain_cmp);
        true
    }
    /// Put a collected tick back without deduplicating it: saved lists may
    /// carry duplicate kind/position entries, and [`Self::unpack`] keeps them.
    fn restore(&mut self, tick: ScheduledTick) {
        self.positions_mut().insert(tick.key());
        self.build();
        self.queue.push(tick, ScheduledTick::drain_cmp);
    }
    /// Park a suppressed due tick without keeping it in the active heap.
    pub fn defer(&mut self, tick: ScheduledTick) -> bool {
        if !self.positions_mut().insert(tick.key()) {
            return false;
        }
        self.build();
        self.deferred.push(tick);
        true
    }
    /// Move any parked deferred ticks back into the active heap.
    pub fn wake_deferred(&mut self) -> Option<ScheduledTick> {
        if self.deferred.is_empty() {
            return None;
        }
        for tick in self.deferred.drain(..) {
            self.queue.push(tick, ScheduledTick::drain_cmp);
        }
        self.queue.peek()
    }
    pub fn has_scheduled(&self, pos: BlockPos, kind: TickTypeId) -> bool {
        self.positions().contains(&(kind, pos))
    }
    /// Whether saved ticks still wait to be unpacked.
    pub fn has_pending(&self) -> bool {
        self.unbuilt.is_none() && self.pending.as_ref().is_some_and(|p| !p.is_empty())
    }
    pub fn count(&self) -> usize {
        self.queue.values.len() + self.remaining_saved().len() + self.deferred.len()
    }
    fn remaining_saved(&self) -> &[SavedTick] {
        let done = self.unbuilt.as_ref().map_or(0, |run| run.consumed);
        &self.pending.as_deref().unwrap_or_default()[done..]
    }
    /// Heap traversal order, as exposed by vanilla getAll, rather than sorted order.
    pub fn queued(&self) -> Cow<'_, [ScheduledTick]> {
        match (&self.unbuilt, &self.pending) {
            (Some(unbuilt), Some(pending)) => Cow::Owned(unbuilt.queue(pending).values),
            _ => Cow::Borrowed(&self.queue.values),
        }
    }
    /// Parked deferred ticks in this chunk.
    pub fn deferred(&self) -> &[ScheduledTick] {
        &self.deferred
    }
    pub fn remove_if(&mut self, mut predicate: impl FnMut(ScheduledTick) -> bool) {
        self.build();
        self.positions_mut();
        let positions = self.positions.get_mut().expect("just set");
        self.queue.remove_if(
            |tick| {
                if !predicate(tick) {
                    return false;
                }
                positions.remove(&tick.key());
                true
            },
            ScheduledTick::drain_cmp,
        );
        self.deferred.retain(|&tick| {
            if predicate(tick) {
                positions.remove(&tick.key());
                false
            } else {
                true
            }
        });
        self.trim();
    }
    pub fn pack(&self, game_time: i64) -> Vec<SavedTick> {
        let mut saved = self.remaining_saved().to_vec();
        if let Some(unbuilt) = &self.unbuilt {
            // List order is the queue's `sub_tick_order`: what packing the built queue gives.
            for tick in &mut saved {
                let trigger = unbuilt.time.wrapping_add(i64::from(tick.delay));
                tick.delay = trigger.wrapping_sub(game_time) as i32;
            }
        }
        let mut queued = self.queue.values.clone();
        queued.extend_from_slice(&self.deferred);
        queued.sort_by_key(|t| t.sub_tick_order);
        saved.extend(queued.into_iter().map(|t| t.saved(game_time)));
        saved
    }
    pub fn unpack(&mut self, game_time: i64) {
        if !self.has_pending() {
            if self.unbuilt.is_none() {
                self.pending = None;
            }
            return;
        }
        // Pending saved ticks can share the chunk only with ticks scheduled since it loaded.
        if self.queue.values.is_empty() && self.deferred.is_empty() {
            let head = self
                .pending
                .as_deref()
                .and_then(|p| unpacked(p, game_time).min_by(|a, b| a.drain_cmp(*b)));
            if let Some(head) = head {
                self.unbuilt = Some(Box::new(Unbuilt {
                    time: game_time,
                    head,
                    consumed: 0,
                }));
            }
        } else if let Some(pending) = self.pending.take() {
            for tick in unpacked(&pending, game_time) {
                self.queue.push(tick, ScheduledTick::drain_cmp);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TickArea {
    pub min: BlockPos,
    pub max: BlockPos,
}
impl TickArea {
    pub fn new(a: BlockPos, b: BlockPos) -> Self {
        Self {
            min: BlockPos::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)),
            max: BlockPos::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z)),
        }
    }
    pub fn contains(self, pos: BlockPos) -> bool {
        (self.min.x..=self.max.x).contains(&pos.x)
            && (self.min.y..=self.max.y).contains(&pos.y)
            && (self.min.z..=self.max.z).contains(&pos.z)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleResult {
    Added,
    Duplicate,
    MissingChunk,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TickError {
    AlreadyCollecting,
    NotCollecting,
    TicksRemain,
    ChunkAlreadyAdded,
    WrongChunk,
}
impl std::fmt::Display for TickError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "scheduled tick invariant: {self:?}")
    }
}
impl std::error::Error for TickError {}

/// The head's collection order and next deadline, without the block position
/// and tick kind that are needed only when we poll the chunk itself.
#[derive(Clone, Copy, PartialEq, Eq)]
struct DueChunk {
    key: i64,
    deadline: i64,
    order: (TickPriority, i64),
    /// This chunk was already recorded in `dirty_chunks` by an earlier pop
    /// in the same collection; nothing drains that set mid-collection, so
    /// later pops of it need not hash into it again. Not part of the heap
    /// comparison, which reads `order` alone.
    dirty: bool,
}
impl DueChunk {
    fn new(key: i64, head: ScheduledTick) -> Self {
        Self {
            key,
            deadline: head.trigger_tick,
            order: head.intra_key(),
            dirty: false,
        }
    }
}

/// One key polled during a collection, linked from its chunk's head through
/// the level's arena so settlement removes a partially drained chunk's keys
/// without per-chunk storage or allocation.
#[derive(Clone, Copy)]
struct PolledKey {
    key: (TickTypeId, BlockPos),
    /// 1-based index of the previous entry for the same chunk, or `0`.
    next: u32,
}

#[derive(Default)]
pub struct LevelTicks {
    chunks: FxHashMap<i64, ChunkTicks>,
    deadlines: DeadlineIndex,
    dirty_chunks: FxHashSet<i64>,
    // Cached heads are live only during the exclusive borrow in begin_tick.
    containers_to_tick: Heap<DueChunk>,
    /// Chunks to settle, once per collection. Chunks with a position
    /// set link the keys to remove through `polled_arena`.
    polled_chunks: Vec<i64>,
    polled_arena: Vec<PolledKey>,
    to_run: VecDeque<ScheduledTick>,
    already_run: Vec<ScheduledTick>,
    to_run_set: FxHashSet<(TickTypeId, BlockPos)>,
    collecting: bool,
    /// The most ticks one pass collected since the last [`Self::trim`].
    pass_peak: usize,
}
impl LevelTicks {
    /// Whether a pass owns ticks outside the chunk queues. A move of
    /// queued work must wait until the pass finishes or stops.
    pub fn is_collecting(&self) -> bool {
        self.collecting
    }

    pub fn add_chunk(&mut self, pos: ChunkPos, ticks: ChunkTicks) -> Result<(), TickError> {
        let key = pos.pack();
        if self.chunks.contains_key(&key) {
            return Err(TickError::ChunkAlreadyAdded);
        }
        if ticks.queue.values.iter().any(|t| t.pos.chunk() != pos)
            || ticks
                .pending
                .as_ref()
                .is_some_and(|p| p.iter().any(|t| t.pos.chunk() != pos))
        {
            return Err(TickError::WrongChunk);
        }
        if let Some(tick) = ticks.peek() {
            self.deadlines.put(key, tick.trigger_tick);
        }
        self.chunks.insert(key, ticks);
        Ok(())
    }
    /// Gives back the room the chunk tables kept from a larger view.
    pub fn shrink_to_fit(&mut self) {
        self.chunks.shrink_to_fit();
        self.dirty_chunks.shrink_to_fit();
    }
    /// Gives back room far above what the chunks here and the passes since the last call needed:
    /// the pass buffers are empty between passes, so their lengths now say nothing.
    pub fn trim(&mut self) {
        crate::room::map(&mut self.chunks);
        let need = self.dirty_chunks.len();
        crate::room::set(&mut self.dirty_chunks, need);
        let need =
            std::mem::take(&mut self.pass_peak).max(self.to_run.len() + self.already_run.len());
        crate::room::vec(&mut self.polled_chunks, need);
        crate::room::vec(&mut self.polled_arena, need);
        crate::room::deque(&mut self.to_run, need);
        crate::room::vec(&mut self.already_run, need);
        crate::room::set(&mut self.to_run_set, need);
    }
    /// LevelTicks.removeContainer: ticks of the chunk already collected for this pass still run.
    pub fn remove_chunk(&mut self, pos: ChunkPos) -> Option<ChunkTicks> {
        let key = pos.pack();
        self.dirty_chunks.remove(&key);
        self.deadlines.remove(key);
        self.chunks.remove(&key)
    }
    pub fn chunk(&self, pos: ChunkPos) -> Option<&ChunkTicks> {
        self.chunks.get(&pos.pack())
    }
    pub fn has_pending(&self, pos: ChunkPos) -> bool {
        self.chunks
            .get(&pos.pack())
            .is_some_and(ChunkTicks::has_pending)
    }
    pub fn unpack_chunk(&mut self, pos: ChunkPos, game_time: i64) {
        if let Some(chunk) = self.chunks.get_mut(&pos.pack()) {
            chunk.unpack(game_time);
            if let Some(tick) = chunk.peek() {
                self.deadlines.put(pos.pack(), tick.trigger_tick);
            }
        }
    }
    pub fn schedule(&mut self, tick: ScheduledTick) -> ScheduleResult {
        let key = tick.pos.chunk().pack();
        let Some(chunk) = self.chunks.get_mut(&key) else {
            return ScheduleResult::MissingChunk;
        };
        if !chunk.schedule(tick) {
            return ScheduleResult::Duplicate;
        }
        if chunk.peek() == Some(tick) {
            self.deadlines.put(key, tick.trigger_tick);
        }
        self.dirty_chunks.insert(key);
        ScheduleResult::Added
    }
    /// Park a suppressed due tick in its chunk without re-entering the active due queue,
    /// removing the consumed entry from `already_run` so same-tick area copies do not see
    /// the old deadline.
    pub fn defer(&mut self, tick: ScheduledTick) -> ScheduleResult {
        if self
            .already_run
            .last()
            .is_some_and(|t| t.key() == tick.key())
        {
            self.already_run.pop();
        } else if let Some(i) = self.already_run.iter().rposition(|t| t.key() == tick.key()) {
            self.already_run.swap_remove(i);
        }
        let key = tick.pos.chunk().pack();
        let Some(chunk) = self.chunks.get_mut(&key) else {
            return ScheduleResult::MissingChunk;
        };
        if !chunk.defer(tick) {
            return ScheduleResult::Duplicate;
        }
        self.dirty_chunks.insert(key);
        ScheduleResult::Added
    }
    /// Wake all parked deferred ticks across loaded chunks so they run on the next due pass.
    pub fn wake_deferred(&mut self) {
        for (&key, chunk) in &mut self.chunks {
            if let Some(head) = chunk.wake_deferred() {
                self.deadlines.put(key, head.trigger_tick);
            }
        }
    }
    /// Drain chunks whose tick queue changed via insert, dequeue, or clear.
    pub fn drain_dirty_chunks(&mut self) -> impl Iterator<Item = ChunkPos> + '_ {
        self.dirty_chunks.drain().map(ChunkPos::unpack)
    }
    pub fn has_scheduled(&self, pos: BlockPos, kind: TickTypeId) -> bool {
        self.chunk(pos.chunk())
            .is_some_and(|c| c.has_scheduled(pos, kind))
    }
    pub fn will_tick_this_tick(&mut self, pos: BlockPos, kind: TickTypeId) -> bool {
        if self.to_run_set.is_empty() && !self.to_run.is_empty() {
            self.to_run_set.extend(self.to_run.iter().map(|t| t.key()));
        }
        self.to_run_set.contains(&(kind, pos))
    }
    pub fn count(&self) -> usize {
        self.chunks.values().map(ChunkTicks::count).sum()
    }
    /// Every unpacked queued tick, in no particular order.
    pub fn all_queued(&self) -> impl Iterator<Item = ScheduledTick> + '_ {
        self.chunks.values().flat_map(|c| c.queued().into_owned())
    }
    fn record_polled(arena: &mut Vec<PolledKey>, chunk: &mut ChunkTicks, tick: ScheduledTick) {
        // Without an existing index the consumed prefix already records
        // the removals. Each chunk is enrolled for settlement on its first pop.
        if chunk.positions.get().is_none() {
            return;
        }
        let head = arena.len() as u32 + 1;
        arena.push(PolledKey {
            key: tick.key(),
            next: chunk.polled_head,
        });
        chunk.polled_head = head;
    }
    /// Whether a new collection can be skipped. The earliest deadline is a
    /// lower bound, so a queue that might have work still needs the usual
    /// chunk eligibility checks. Leave active collections to `begin_tick`.
    pub fn can_skip_tick(&self, game_time: i64) -> bool {
        !self.collecting && !self.deadlines.has_due(game_time)
    }
    /// Collect due ticks for dispatch by [`Self::next_tick`]. Scheduling
    /// during dispatch affects a later collection, not this batch.
    pub fn begin_tick(
        &mut self,
        game_time: i64,
        maximum: i32,
        mut can_tick: impl FnMut(ChunkPos) -> bool,
    ) -> Result<(), TickError> {
        if self.collecting {
            return Err(TickError::AlreadyCollecting);
        }
        self.collecting = true;
        if !self.deadlines.has_due(game_time) {
            return Ok(());
        }
        let mut containers = std::mem::take(&mut self.containers_to_tick);
        let chunks = &mut self.chunks;
        let compare = |a: DueChunk, b: DueChunk| a.order.cmp(&b.order);
        self.deadlines.visit(|key, deadline| {
            // A chunk outside simulation distance can stay overdue for many
            // ticks. Check eligibility before looking up its queue.
            if *deadline > game_time || !can_tick(ChunkPos::unpack(key)) {
                return false;
            }
            // LevelTicks keeps each indexed deadline in sync with its head.
            let head = chunks[&key]
                .peek()
                .expect("deadline without a scheduled tick");
            debug_assert_eq!(*deadline, head.trigger_tick);
            containers.push(DueChunk::new(key, head), compare);
            true
        });
        let maximum = maximum.max(0) as usize;
        while self.to_run.len() < maximum {
            let Some(DueChunk { key, dirty, .. }) = containers.pop(compare) else {
                break;
            };
            let chunk = self.chunks.get_mut(&key).unwrap();
            let tick = chunk.poll_collected().unwrap();
            Self::record_polled(&mut self.polled_arena, chunk, tick);
            self.to_run.push_back(tick);
            let mut dirty = dirty;
            if !dirty {
                self.polled_chunks.push(key);
                self.dirty_chunks.insert(key);
                dirty = true;
            }
            let competing = containers.peek().map(|head| head.order);
            while self.to_run.len() < maximum {
                let Some(head) = chunk.peek() else {
                    break;
                };
                if head.trigger_tick > game_time
                    || competing.is_some_and(|other| head.intra_key() > other)
                {
                    break;
                }
                let tick = chunk.poll_collected().unwrap();
                Self::record_polled(&mut self.polled_arena, chunk, tick);
                self.to_run.push_back(tick);
            }
            if let Some(head) = chunk.peek() {
                if head.trigger_tick <= game_time && self.to_run.len() < maximum {
                    let mut due = DueChunk::new(key, head);
                    due.dirty = dirty;
                    containers.push(due, compare);
                } else {
                    self.deadlines.put(key, head.trigger_tick);
                }
            }
        }
        for head in &containers.values {
            self.deadlines.put(head.key, head.deadline);
        }
        containers.values.clear();
        self.containers_to_tick = containers;
        self.pass_peak = self.pass_peak.max(self.to_run.len());
        // Collection is done and nothing has observed the deferred removals;
        // settle each polled chunk now, before dispatch can schedule again.
        let mut polled = std::mem::take(&mut self.polled_chunks);
        for &key in &polled {
            let Some(chunk) = self.chunks.get_mut(&key) else {
                continue;
            };
            if chunk.queue.values.is_empty()
                && chunk.pending.as_ref().is_none_or(|p| p.is_empty())
                && chunk.deferred.is_empty()
            {
                // The last poll gave the whole set back.
                chunk.polled_head = 0;
                continue;
            }
            // Keep a saved list of 64 or more only while at least an
            // eighth of it is live. Below that, build just the survivors.
            if chunk.unbuilt.as_ref().is_some_and(|r| {
                let left = chunk.remaining_saved().len();
                r.consumed + left >= 64 && r.consumed > 7 * left
            }) {
                chunk.build();
                chunk.trim();
            }
            let mut index = chunk.polled_head;
            while index != 0 {
                let entry = self.polled_arena[(index - 1) as usize];
                chunk.positions_mut().remove(&entry.key);
                index = entry.next;
            }
            chunk.polled_head = 0;
            chunk.trim_positions();
        }
        polled.clear();
        self.polled_chunks = polled;
        self.polled_arena.clear();
        Ok(())
    }
    /// Pop immediately before invoking block/fluid behavior. The current tick is
    /// already-run, absent from will_tick, and available to area copying.
    pub fn next_tick(&mut self) -> Result<Option<ScheduledTick>, TickError> {
        if !self.collecting {
            return Err(TickError::NotCollecting);
        }
        let Some(tick) = self.to_run.pop_front() else {
            return Ok(None);
        };
        if !self.to_run_set.is_empty() {
            self.to_run_set.remove(&tick.key());
        }
        self.already_run.push(tick);
        Ok(Some(tick))
    }
    pub fn finish_tick(&mut self) -> Result<(), TickError> {
        if !self.collecting {
            return Err(TickError::NotCollecting);
        }
        if !self.to_run.is_empty() {
            return Err(TickError::TicksRemain);
        }
        self.already_run.clear();
        self.to_run_set.clear();
        self.collecting = false;
        Ok(())
    }
    /// [`Self::finish_tick`] for a pass that may have stopped early: due ticks it did not reach
    /// go back to their chunks with the time and order they had, so the next pass runs them. Each
    /// replaces a tick of its kind and position scheduled during the pass: the first one wins, as
    /// in [`ChunkTicks::schedule`]. One whose chunk was removed during the pass has no queue to go
    /// back to and is dropped.
    pub fn stop_tick(&mut self) -> Result<(), TickError> {
        if !self.collecting {
            return Err(TickError::NotCollecting);
        }
        let mut replaced: FxHashMap<i64, FxHashSet<(TickTypeId, BlockPos)>> = FxHashMap::default();
        for tick in &self.to_run {
            if self.has_scheduled(tick.pos, tick.kind) {
                let key = tick.pos.chunk().pack();
                replaced.entry(key).or_default().insert(tick.key());
            }
        }
        for (key, again) in replaced {
            if let Some(chunk) = self.chunks.get_mut(&key) {
                chunk.remove_if(|tick| again.contains(&tick.key()));
                // The removed replacement may have been the head, with the
                // restored tick due later than the next tick still queued.
                if let Some(head) = chunk.peek() {
                    self.deadlines.put(key, head.trigger_tick);
                }
            }
        }
        while let Some(tick) = self.to_run.pop_front() {
            let key = tick.pos.chunk().pack();
            if let Some(chunk) = self.chunks.get_mut(&key) {
                chunk.restore(tick);
                if chunk.peek() == Some(tick) {
                    self.deadlines.put(key, tick.trigger_tick);
                }
                self.dirty_chunks.insert(key);
            }
        }
        self.finish_tick()
    }
    pub fn tick(
        &mut self,
        game_time: i64,
        maximum: i32,
        can_tick: impl FnMut(ChunkPos) -> bool,
        mut run: impl FnMut(&mut Self, ScheduledTick),
    ) -> Result<(), TickError> {
        self.begin_tick(game_time, maximum, can_tick)?;
        while let Some(tick) = self.next_tick()? {
            run(self, tick);
        }
        self.finish_tick()
    }
    fn chunks_in_area(&self, area: TickArea) -> Vec<i64> {
        let min = area.min.chunk();
        let max = area.max.chunk();
        if min.x > max.x || min.z > max.z {
            return Vec::new();
        }
        let width = (i64::from(max.x) - i64::from(min.x) + 1) as u64;
        let depth = (i64::from(max.z) - i64::from(min.z) + 1) as u64;
        // Small edits should probe their grid rather than scan every loaded chunk.
        // Large empty areas should visit loaded chunks rather than the empty grid.
        if width * depth <= self.chunks.len() as u64 {
            let mut keys = Vec::new();
            for x in min.x..=max.x {
                for z in min.z..=max.z {
                    let key = ChunkPos::new(x, z).pack();
                    if self.chunks.contains_key(&key) {
                        keys.push(key);
                    }
                }
            }
            return keys;
        }
        let mut keys: Vec<_> = self
            .chunks
            .keys()
            .copied()
            .filter(|key| {
                let pos = ChunkPos::unpack(*key);
                (min.x..=max.x).contains(&pos.x) && (min.z..=max.z).contains(&pos.z)
            })
            .collect();
        keys.sort_by_key(|key| {
            let p = ChunkPos::unpack(*key);
            (p.x, p.z)
        });
        keys
    }
    pub fn clear_area(&mut self, area: TickArea) {
        for key in self.chunks_in_area(area) {
            let chunk = self.chunks.get_mut(&key).unwrap();
            let old = chunk.peek();
            let before = chunk.count();
            chunk.remove_if(|tick| area.contains(tick.pos));
            if chunk.count() != before {
                self.dirty_chunks.insert(key);
            }
            if chunk.peek() != old {
                if let Some(tick) = chunk.peek() {
                    self.deadlines.put(key, tick.trigger_tick);
                } else {
                    self.deadlines.remove(key);
                }
            }
        }
        self.already_run.retain(|tick| !area.contains(tick.pos));
        self.to_run.retain(|tick| !area.contains(tick.pos));
        // Vanilla clearArea leaves its lazily computed membership set intact.
    }
    /// The ticks `copyAreaFrom` reads in its source level.
    pub fn area_ticks(&self, area: TickArea) -> Vec<ScheduledTick> {
        let mut ticks: Vec<_> = self
            .already_run
            .iter()
            .chain(self.to_run.iter())
            .copied()
            .filter(|t| area.contains(t.pos))
            .collect();
        for key in self.chunks_in_area(area) {
            let chunk = &self.chunks[&key];
            ticks.extend(
                chunk
                    .queued()
                    .iter()
                    .chain(chunk.deferred().iter())
                    .copied()
                    .filter(|t| area.contains(t.pos)),
            );
        }
        ticks
    }
    /// Schedules another level's `area_ticks` here, `offset` away and after one another.
    pub fn schedule_copy(&mut self, ticks: Vec<ScheduledTick>, offset: BlockPos) {
        let Some(min) = ticks.iter().map(|t| t.sub_tick_order).min() else {
            return;
        };
        let max = ticks.iter().map(|t| t.sub_tick_order).max().unwrap();
        for mut tick in ticks {
            tick.pos = tick.pos.offset(offset.x, offset.y, offset.z);
            tick.sub_tick_order = tick
                .sub_tick_order
                .wrapping_sub(min)
                .wrapping_add(max)
                .wrapping_add(1);
            self.schedule(tick);
        }
    }
    pub fn copy_area(&mut self, area: TickArea, offset: BlockPos) {
        self.schedule_copy(self.area_ticks(area), offset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tick(kind: u32, x: i32, time: i64, priority: i32, order: i64) -> ScheduledTick {
        ScheduledTick {
            kind: TickTypeId(kind),
            pos: BlockPos::new(x, 64, 0),
            trigger_tick: time,
            priority: TickPriority::by_value(priority),
            sub_tick_order: order,
        }
    }
    fn level() -> LevelTicks {
        let mut level = LevelTicks::default();
        for x in -1..=2 {
            level
                .add_chunk(ChunkPos::new(x, 0), ChunkTicks::default())
                .unwrap();
        }
        level
    }
    /// A generation burst: thousands of ticks scheduled, some removed, then run. The trimmed queue keeps
    /// the heap order of an untrimmed one at every step (vanilla's getAll order), polls the same ticks, and
    /// gives its capacity back once drained.
    #[test]
    fn a_trimmed_queue_keeps_the_untrimmed_order_and_gives_memory_back() {
        let mut chunk = ChunkTicks::default();
        let mut plain: Heap<ScheduledTick> = Heap::default();
        let mut seed = 0x2545_f491_u32;
        let mut next = |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        for order in 0..4000 {
            let t = tick(
                next(3),
                next(16) as i32 + 1000 * order as i32,
                next(40) as i64,
                next(7) as i32 - 3,
                order,
            );
            assert!(chunk.schedule(t));
            plain.push(t, ScheduledTick::drain_cmp);
        }
        let cut = |t: ScheduledTick| t.pos.x % 7 == 0;
        chunk.remove_if(cut);
        plain.remove_if(cut, ScheduledTick::drain_cmp);
        assert_eq!(chunk.queued(), &plain.values[..]);
        while let Some(t) = chunk.poll() {
            assert_eq!(Some(t), plain.pop(ScheduledTick::drain_cmp));
            assert_eq!(chunk.queued(), &plain.values[..]);
            assert!(!chunk.has_scheduled(t.pos, t.kind));
        }
        assert!(plain.values.is_empty());
        assert_eq!(chunk.queue.values.capacity(), 0);
        assert_eq!(chunk.positions().capacity(), 0);
    }
    #[test]
    fn settlement_reclaims_position_capacity_of_a_partially_drained_chunk() {
        let mut level = level();
        for order in 0..3999_u32 {
            assert_eq!(
                level.schedule(tick(order, 0, 0, 0, i64::from(order))),
                ScheduleResult::Added
            );
        }
        assert_eq!(
            level.schedule(tick(3999, 0, 1000, 0, 3999)),
            ScheduleResult::Added
        );
        let key = ChunkPos::new(0, 0).pack();
        assert!(level.chunks[&key].positions().capacity() >= 64);
        level.tick(0, 10_000, |_| true, |_, _| {}).unwrap();
        assert_eq!(level.count(), 1);
        assert!(level.has_scheduled(BlockPos::new(0, 64, 0), TickTypeId(3999)));
        let chunk = &level.chunks[&key];
        assert_eq!(chunk.positions().len(), 1);
        assert!(chunk.positions().capacity() < 64);
    }
    #[test]
    fn pass_buffers_keep_their_room_while_batches_stay_large() {
        let mut level = level();
        for order in 0..40_000_u32 {
            level.schedule(tick(order, 0, 0, 0, i64::from(order)));
        }
        level.tick(0, 40_000, |_| true, |_, _| {}).unwrap();
        level.trim();
        assert!(
            level.already_run.capacity() >= 40_000,
            "a pass just used it"
        );
        level.trim();
        assert_eq!(level.already_run.capacity(), 0, "idle since the last trim");
    }
    #[test]
    fn tied_ticks_keep_vanilla_order_when_a_collision_chain_wraps() {
        let mut level = LevelTicks::default();
        for x in [62, 63, 114, 124, 1, 0] {
            level
                .add_chunk(ChunkPos::new(x, 0), ChunkTicks::default())
                .unwrap();
            level.schedule(tick(0, x * 16, 1, 0, 0));
        }
        let mut ran = Vec::new();
        level
            .tick(1, 10, |_| true, |_, tick| ran.push(tick.pos.x / 16))
            .unwrap();
        // fastutil 8.5.19 iterator removal visits 0, 62, 1, 124, 114, 63.
        // The JDK priority queue breaks exact ties by replacing the root with the last entry.
        assert_eq!(ran, [0, 63, 114, 124, 1, 62]);
    }
    #[test]
    fn due_chunks_compete_by_priority_not_trigger_time() {
        let mut level = level();
        for tick in [
            tick(0, 0, 1, 3, 10),
            tick(1, 1, 2, -3, 11),
            tick(2, 16, 3, 0, 12),
        ] {
            assert_eq!(level.schedule(tick), ScheduleResult::Added);
        }
        assert_eq!(
            level.schedule(tick(0, 0, -100, -3, -10)),
            ScheduleResult::Duplicate
        );
        let mut ran = Vec::new();
        level
            .tick(10, 10, |_| true, |_, tick| ran.push(tick.kind.0))
            .unwrap();
        assert_eq!(ran, [2, 0, 1]);
        assert_eq!(level.count(), 0);
    }
    #[test]
    fn callback_scheduling_waits_until_the_next_collection() {
        let mut level = level();
        let original = tick(0, 0, 0, 0, 0);
        level.schedule(original);
        let mut ran = 0;
        level
            .tick(
                0,
                100,
                |_| true,
                |level, tick| {
                    ran += 1;
                    assert!(!level.will_tick_this_tick(tick.pos, tick.kind));
                    assert_eq!(level.schedule(tick), ScheduleResult::Added);
                    assert!(level.has_scheduled(tick.pos, tick.kind));
                },
            )
            .unwrap();
        assert_eq!(ran, 1);
        assert_eq!(level.count(), 1);
        level.tick(0, 100, |_| true, |_, _| ran += 1).unwrap();
        assert_eq!(ran, 2);
        assert_eq!(level.count(), 0);
    }
    #[test]
    fn dispatch_can_replace_the_head_of_a_deferred_chunk() {
        let mut level = level();
        let original = tick(0, 0, 0, 0, 0);
        let deferred = tick(1, 16, 0, 0, 1);
        let earlier = tick(2, 17, -1, -1, 2);
        assert_eq!(level.schedule(original), ScheduleResult::Added);
        assert_eq!(level.schedule(deferred), ScheduleResult::Added);

        level.begin_tick(0, 1, |_| true).unwrap();
        assert_eq!(level.next_tick().unwrap(), Some(original));
        assert_eq!(level.schedule(earlier), ScheduleResult::Added);
        assert!(!level.will_tick_this_tick(earlier.pos, earlier.kind));
        assert!(level.has_scheduled(earlier.pos, earlier.kind));
        assert_eq!(level.next_tick().unwrap(), None);
        level.finish_tick().unwrap();

        let mut ran = Vec::new();
        level
            .tick(0, 100, |_| true, |_, tick| ran.push(tick))
            .unwrap();
        assert_eq!(ran, [earlier, deferred]);
        assert_eq!(level.count(), 0);
    }
    /// Reference collection keeps only chunk IDs and looks up live heads
    /// for comparisons, as before caching. The deadline and JDK heap
    /// primitives are unchanged and shared between implementations.
    fn collect_with_live_heads(
        level: &mut LevelTicks,
        game_time: i64,
        maximum: i32,
        mut can_tick: impl FnMut(ChunkPos) -> bool,
    ) -> Vec<ScheduledTick> {
        let chunks = &mut level.chunks;
        let deadlines = &mut level.deadlines;
        let mut containers = Heap::<i64>::default();
        let compare = |chunks: &FxHashMap<i64, ChunkTicks>, a, b| {
            chunks[&a]
                .peek()
                .unwrap()
                .intra_cmp(chunks[&b].peek().unwrap())
        };
        deadlines.visit(|key, deadline| {
            if *deadline > game_time {
                return false;
            }
            let Some(head) = chunks.get(&key).and_then(ChunkTicks::peek) else {
                return true;
            };
            if head.trigger_tick > game_time {
                *deadline = head.trigger_tick;
                return false;
            }
            if !can_tick(ChunkPos::unpack(key)) {
                return false;
            }
            containers.push(key, |a, b| compare(chunks, a, b));
            true
        });
        let maximum = maximum.max(0) as usize;
        let mut to_run = Vec::new();
        while to_run.len() < maximum {
            let Some(key) = containers.pop(|a, b| compare(chunks, a, b)) else {
                break;
            };
            to_run.push(chunks.get_mut(&key).unwrap().poll().unwrap());
            let competing = containers.peek().and_then(|key| chunks[&key].peek());
            let chunk = chunks.get_mut(&key).unwrap();
            while to_run.len() < maximum {
                let Some(head) = chunk.peek() else {
                    break;
                };
                if head.trigger_tick > game_time
                    || competing.is_some_and(|other| head.intra_cmp(other) == Ordering::Greater)
                {
                    break;
                }
                to_run.push(chunk.poll().unwrap());
            }
            if let Some(head) = chunk.peek() {
                if head.trigger_tick <= game_time && to_run.len() < maximum {
                    containers.push(key, |a, b| compare(chunks, a, b));
                } else {
                    deadlines.put(key, head.trigger_tick);
                }
            }
        }
        for key in containers.values {
            deadlines.put(key, chunks[&key].peek().unwrap().trigger_tick);
        }
        to_run
    }
    #[test]
    fn cached_heads_match_live_head_collection_with_equal_keys() {
        for seed in 1..=16u32 {
            let mut state = seed;
            let mut next = |n: u32| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state % n
            };
            let mut actual = LevelTicks::default();
            for x in -20..=20 {
                let pos = ChunkPos::new(x, 0);
                // Each saved head unpacks with the same intra-order key.
                // Other ticks become due later and compete across chunks.
                let saved = tick(0, x * 16, -2, 0, 0).saved(0);
                actual
                    .add_chunk(pos, ChunkTicks::from_saved(vec![saved]))
                    .unwrap();
                actual.unpack_chunk(pos, 0);
                for slot in 1..=next(12) as i32 {
                    let scheduled = tick(
                        0,
                        x * 16 + slot,
                        i64::from(next(7)) - 1,
                        next(7) as i32 - 3,
                        i64::from(next(5)) - 2,
                    );
                    assert_eq!(actual.schedule(scheduled), ScheduleResult::Added);
                }
            }
            let mut reference = LevelTicks {
                chunks: actual.chunks.clone(),
                deadlines: actual.deadlines.clone(),
                ..LevelTicks::default()
            };

            for (step, time) in [-2, -2, -1, 0, 1, 2, 3, 4, 5, 6].into_iter().enumerate() {
                let (maximum, blocked) = match (step, time) {
                    (0, _) => (-((seed % 2) as i32), 10),
                    (_, 6) => (i32::MAX, 10),
                    _ => (1 + next(24) as i32, next(10) as i32),
                };
                let can_tick = |pos: ChunkPos| pos.x.rem_euclid(10) != blocked;
                let expected = collect_with_live_heads(&mut reference, time, maximum, can_tick);
                let mut ran = Vec::new();
                actual
                    .tick(time, maximum, can_tick, |_, tick| ran.push(tick))
                    .unwrap();
                assert_eq!(ran, expected, "seed {seed}, step {step}, time {time}");
            }
            assert_eq!(actual.count(), 0);
        }
    }
    #[test]
    fn pending_ticks_keep_list_order_and_java_time_overflow() {
        let a = tick(0, 0, i64::MAX, -9, 10).saved(i64::MIN);
        assert_eq!(a.delay, -1);
        let b = SavedTick {
            delay: 1,
            kind: TickTypeId(1),
            ..a
        };
        let mut chunk = ChunkTicks::from_saved(vec![a, b, a]);
        assert_eq!(chunk.count(), 3);
        assert!(chunk.peek().is_none());
        assert!(!chunk.schedule(tick(0, 0, 100, 0, 0)));
        chunk.unpack(i64::MAX);
        assert_eq!(chunk.count(), 3);
        assert_eq!(chunk.poll().unwrap().trigger_tick, i64::MIN);
        assert_eq!(chunk.poll().unwrap().sub_tick_order, -3);
        assert_eq!(chunk.poll().unwrap().sub_tick_order, -1);
        chunk.unpack(0);
        assert_eq!(chunk.count(), 0);
    }
    #[test]
    fn unpacked_ticks_that_never_run_stay_saved_and_read_like_a_queue() {
        let saved: Vec<_> = (0..40)
            .map(|i| {
                tick(
                    i % 3,
                    (i % 7) as i32,
                    i64::from(i * 13 % 11),
                    (i % 5) as i32 - 2,
                    0,
                )
                .saved(0)
            })
            .collect();
        let mut plain: Heap<ScheduledTick> = Heap::default();
        for (order, t) in (-40..).zip(&saved) {
            plain.push(t.unpack(100, order), ScheduledTick::drain_cmp);
        }
        let mut chunk = ChunkTicks::from_saved(saved.clone());
        chunk.unpack(100);
        assert!(!chunk.has_pending());
        assert_eq!(chunk.peek(), plain.peek());
        assert_eq!(chunk.queued()[..], plain.values[..]);
        let later: Vec<_> = saved
            .iter()
            .map(|t| SavedTick {
                delay: t.delay - 30,
                ..*t
            })
            .collect();
        assert_eq!(chunk.pack(130), later);
        assert_eq!(chunk.queue.values.capacity(), 0);
        assert!(chunk.positions.get().is_none());
        assert!(chunk.has_scheduled(saved[5].pos, saved[5].kind));
        assert_eq!(chunk.count(), 40);
        while let Some(t) = plain.pop(ScheduledTick::drain_cmp) {
            assert_eq!(chunk.poll(), Some(t));
        }
        assert_eq!(chunk.poll(), None);
    }
    #[test]
    fn saved_runs_keep_the_heap_order_across_a_cut_and_an_edit() {
        let chunks = [ChunkPos::new(-1, 0), ChunkPos::new(0, 0)];
        let mut expected = LevelTicks::default();
        let mut actual = LevelTicks::default();
        for pos in chunks {
            // Duplicate keys survive unpacking. Polling their first occurrence
            // clears membership even if the duplicate has not run yet.
            let saved: Vec<_> = (0..48)
                .map(|i| tick(i % 37, pos.x * 16, 3, 0, 0).saved(0))
                .collect();
            let mut chunk = ChunkTicks::from_saved(saved);
            chunk.unpack(100);
            actual.add_chunk(pos, chunk.clone()).unwrap();
            chunk.build();
            expected.add_chunk(pos, chunk).unwrap();
        }
        for limit in [29, 7, 100] {
            let run = |level: &mut LevelTicks| {
                let mut out = Vec::new();
                level
                    .tick(103, limit, |_| true, |_, t| out.push(t))
                    .unwrap();
                out
            };
            assert_eq!(run(&mut actual), run(&mut expected));
            for pos in chunks {
                let a = actual.chunk(pos).unwrap();
                let b = expected.chunk(pos).unwrap();
                assert_eq!(a.count(), b.count());
                assert_eq!(a.peek(), b.peek());
                assert_eq!(a.queued(), b.queued());
                assert_eq!(a.pack(109), b.pack(109));
                if limit == 29 {
                    assert!(!a.has_scheduled(BlockPos::new(pos.x * 16, 64, 0), TickTypeId(0)));
                }
            }
            if limit == 7 {
                // One chunk now needs a mutable heap while the other drains.
                let extra = tick(0, 0, 103, 0, -21);
                assert_eq!(expected.schedule(extra), ScheduleResult::Added);
                assert_eq!(actual.schedule(extra), ScheduleResult::Added);
            }
        }
        assert_eq!(actual.count(), 0);
    }

    #[test]
    fn disabled_and_removed_chunks_retain_their_queue() {
        let mut level = level();
        level.schedule(tick(0, 0, 0, 0, 0));
        level
            .tick(10, 10, |_| false, |_, _| panic!("disabled chunk ran"))
            .unwrap();
        let chunk = level.remove_chunk(ChunkPos::new(0, 0)).unwrap();
        assert_eq!(chunk.count(), 1);
        assert_eq!(
            level.schedule(tick(1, 0, 0, 0, 0)),
            ScheduleResult::MissingChunk
        );
        level.add_chunk(ChunkPos::new(0, 0), chunk).unwrap();
        let mut ran = Vec::new();
        level
            .tick(10, 1, |_| true, |_, tick| ran.push(tick))
            .unwrap();
        assert_eq!(ran, [tick(0, 0, 0, 0, 0)]);
    }
    #[test]
    fn collection_guards_and_membership_survive_area_mutation() {
        let mut level = level();
        level.schedule(tick(0, 0, 0, 0, 0));
        level.schedule(tick(1, 1, 0, 0, 1));
        level.begin_tick(0, 10, |_| true).unwrap();
        assert_eq!(
            level.begin_tick(0, 10, |_| true),
            Err(TickError::AlreadyCollecting)
        );
        assert_eq!(level.finish_tick(), Err(TickError::TicksRemain));
        assert_eq!(level.next_tick().unwrap().unwrap().kind, TickTypeId(0));
        let probe = BlockPos::new(1, 64, 0);
        assert!(level.will_tick_this_tick(probe, TickTypeId(1)));
        level.clear_area(TickArea::new(probe, probe));
        // Preserve vanilla's stale lazily built set until cleanup.
        assert!(level.will_tick_this_tick(probe, TickTypeId(1)));
        assert!(level.next_tick().unwrap().is_none());
        level.finish_tick().unwrap();
        assert!(!level.will_tick_this_tick(probe, TickTypeId(1)));
        assert_eq!(level.next_tick(), Err(TickError::NotCollecting));
    }
    #[test]
    fn a_stopped_pass_leaves_its_unreached_ticks_for_the_next_one() {
        let mut level = level();
        for order in 0..3 {
            level.schedule(tick(0, order, 5, 0, i64::from(order)));
        }
        level.begin_tick(5, 10, |_| true).unwrap();
        assert_eq!(level.next_tick().unwrap().unwrap().pos.x, 0);
        level.stop_tick().unwrap();
        assert_eq!(level.next_tick(), Err(TickError::NotCollecting));
        level.begin_tick(6, 10, |_| true).unwrap();
        assert_eq!(level.next_tick().unwrap().unwrap().pos.x, 1);
        assert_eq!(level.next_tick().unwrap().unwrap().pos.x, 2);
        assert_eq!(level.next_tick().unwrap(), None);
        level.stop_tick().unwrap();
        assert_eq!(level.stop_tick(), Err(TickError::NotCollecting));
    }
    #[test]
    fn a_stopped_pass_keeps_an_unreached_tick_that_was_scheduled_again() {
        let mut level = level();
        let unreached = tick(0, 1, 5, 0, 1);
        level.schedule(tick(0, 0, 5, 0, 0));
        level.schedule(unreached);
        level.begin_tick(5, 10, |_| true).unwrap();
        assert_eq!(level.next_tick().unwrap().unwrap().pos.x, 0);
        let later = level.schedule(tick(0, 1, 100, 0, 2));
        assert_eq!(later, ScheduleResult::Added);
        level.stop_tick().unwrap();
        assert_eq!(level.count(), 1);
        level.begin_tick(6, 10, |_| true).unwrap();
        assert_eq!(level.next_tick().unwrap(), Some(unreached));
        assert_eq!(level.next_tick().unwrap(), None);
        level.finish_tick().unwrap();
    }
    #[test]
    fn stopping_a_pass_does_not_leave_a_replacements_earlier_deadline() {
        let mut level = level();
        let original = tick(0, 0, 10, 0, 0);
        let other = tick(0, 1, 5, 0, 1);
        level.schedule(original);
        level.begin_tick(10, 10, |_| true).unwrap();
        level.schedule(tick(0, 0, 1, 0, 2));
        level.schedule(other);
        level.stop_tick().unwrap();

        let mut ran = Vec::new();
        for time in [1, 5, 10] {
            level
                .tick(time, 10, |_| true, |_, t| ran.push((time, t)))
                .unwrap();
        }
        assert_eq!(ran, [(5, other), (10, original)]);
    }
    #[test]
    fn a_stopped_pass_keeps_duplicate_ticks_and_drops_a_removed_chunks() {
        let mut level = LevelTicks::default();
        let dup_a = SavedTick {
            kind: TickTypeId(0),
            pos: BlockPos::new(1, 64, 0),
            delay: 0,
            priority: TickPriority::Normal,
        };
        let dup_b = SavedTick {
            kind: TickTypeId(0),
            pos: BlockPos::new(1, 64, 0),
            delay: 0,
            priority: TickPriority::High,
        };
        let first = SavedTick {
            kind: TickTypeId(0),
            pos: BlockPos::new(0, 64, 0),
            delay: 0,
            priority: TickPriority::High,
        };
        let removed_tick = SavedTick {
            kind: TickTypeId(0),
            pos: BlockPos::new(16, 64, 0),
            delay: 0,
            priority: TickPriority::Normal,
        };
        level
            .add_chunk(
                ChunkPos::new(0, 0),
                ChunkTicks::from_saved(vec![first, dup_a, dup_b]),
            )
            .unwrap();
        level
            .add_chunk(
                ChunkPos::new(1, 0),
                ChunkTicks::from_saved(vec![removed_tick]),
            )
            .unwrap();
        level.unpack_chunk(ChunkPos::new(0, 0), 5);
        level.unpack_chunk(ChunkPos::new(1, 0), 5);
        level.begin_tick(5, 10, |_| true).unwrap();
        assert_eq!(level.next_tick().unwrap().unwrap().pos.x, 0);
        assert_eq!(
            level.schedule(tick(0, 1, 100, 0, 99)),
            ScheduleResult::Added
        );
        let removed = level.remove_chunk(ChunkPos::new(1, 0)).unwrap();
        assert_eq!(removed.count(), 0);
        level.stop_tick().unwrap();
        assert_eq!(level.count(), 2);
        level.begin_tick(6, 10, |_| true).unwrap();
        let kept = [
            level.next_tick().unwrap().unwrap(),
            level.next_tick().unwrap().unwrap(),
        ];
        assert_eq!(level.next_tick().unwrap(), None);
        assert_eq!(kept[0].trigger_tick, 5);
        assert_eq!(kept[1].trigger_tick, 5);
        assert_eq!(kept[0].priority, TickPriority::High);
        assert_eq!(kept[1].priority, TickPriority::Normal);
        level.finish_tick().unwrap();
    }
    #[test]
    fn a_collected_tick_still_runs_when_its_chunk_is_removed() {
        let mut level = level();
        level.schedule(tick(0, 0, 5, 0, 0));
        let collected = tick(0, 1, 5, 0, 1);
        level.schedule(collected);
        level.begin_tick(5, 10, |_| true).unwrap();
        level.next_tick().unwrap().unwrap();
        level.remove_chunk(ChunkPos::new(0, 0)).unwrap();
        assert!(level.will_tick_this_tick(collected.pos, collected.kind));
        assert_eq!(level.next_tick().unwrap(), Some(collected));
        assert_eq!(level.next_tick().unwrap(), None);
        level.finish_tick().unwrap();
    }
    #[test]
    fn copying_active_ticks_preserves_relative_order_and_wraps() {
        let mut level = level();
        level.schedule(tick(0, 0, 0, 0, i64::MAX - 1));
        level.schedule(tick(1, 1, 0, 0, i64::MAX));
        level.begin_tick(0, 10, |_| true).unwrap();
        level.next_tick().unwrap();
        level.copy_area(
            TickArea::new(BlockPos::new(0, 64, 0), BlockPos::new(1, 64, 0)),
            BlockPos::new(16, 0, 0),
        );
        let copied = level.chunk(ChunkPos::new(1, 0)).unwrap().queued();
        assert_eq!(copied.len(), 2);
        assert_eq!(copied[0].sub_tick_order, i64::MIN);
        assert_eq!(copied[1].sub_tick_order, i64::MIN + 1);
        while level.next_tick().unwrap().is_some() {}
        level.finish_tick().unwrap();
    }
    #[test]
    fn skipped_begin_tick_matches_unskipped_across_mixed_and_unloaded_ticks() {
        for seed in 1..=8u32 {
            let mut state = seed.wrapping_mul(0x9e37_79b9);
            let mut next = |n: u32| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state % n
            };
            let mut actual = LevelTicks::default();
            for x in -12..=12 {
                let pos = ChunkPos::new(x, 0);
                actual.add_chunk(pos, ChunkTicks::default()).unwrap();
                for slot in 0..next(5) as i32 {
                    // Spread deadlines across overdue, due, and far-future gaps.
                    let trigger = match next(4) {
                        0 => -5 + i64::from(next(3)),
                        1 => 10 + i64::from(next(3)),
                        2 => 30 + i64::from(next(3)),
                        _ => 60 + i64::from(next(3)),
                    };
                    let scheduled = tick(
                        next(2),
                        x * 16 + slot,
                        trigger,
                        next(7) as i32 - 3,
                        i64::from(x * 16 + slot),
                    );
                    assert_eq!(actual.schedule(scheduled), ScheduleResult::Added);
                }
            }
            let mut reference = LevelTicks {
                chunks: actual.chunks.clone(),
                deadlines: actual.deadlines.clone(),
                ..LevelTicks::default()
            };

            // Step through time including empty future-only gaps and flipping
            // can_tick from false to true on overdue ticks.
            for (step, time) in (-10..=70).enumerate() {
                let allow_all = step % 5 == 4 || time >= 65;
                let blocked_mod = (step as i32) % 4;
                let can_tick = |pos: ChunkPos| allow_all || pos.x.rem_euclid(4) != blocked_mod;
                let mut ref_can_tick_calls = 0usize;
                let expected = collect_with_live_heads(&mut reference, time, 12, |pos| {
                    ref_can_tick_calls += 1;
                    can_tick(pos)
                });
                let mut act_can_tick_calls = 0usize;
                let mut ran = Vec::new();
                actual
                    .tick(
                        time,
                        12,
                        |pos| {
                            act_can_tick_calls += 1;
                            can_tick(pos)
                        },
                        |_, tick| ran.push(tick),
                    )
                    .unwrap();
                assert_eq!(ran, expected, "seed {seed}, step {step}, time {time}");
                assert_eq!(
                    act_can_tick_calls, ref_can_tick_calls,
                    "can_tick call count mismatch at seed {seed}, time {time}"
                );
            }
            assert_eq!(actual.count(), 0);
            assert!(!actual.deadlines.has_due(i64::MAX));
        }
    }
    #[test]
    fn deadline_bound_tracks_mutations_and_resets_when_emptied() {
        let mut level = level();
        assert!(level.can_skip_tick(i64::MAX));

        // Fast-skip still enforces collecting state machine.
        level
            .begin_tick(0, 10, |_| panic!("can_tick called on empty"))
            .unwrap();
        assert!(!level.can_skip_tick(0));
        assert_eq!(
            level.begin_tick(0, 10, |_| true),
            Err(TickError::AlreadyCollecting)
        );
        assert_eq!(level.next_tick().unwrap(), None);
        level.finish_tick().unwrap();

        // Scheduling an earlier tick lowers the due threshold (including chunk (0,0) whose key is 0).
        assert_eq!(
            level.schedule(tick(0, 16, 100, 0, 0)),
            ScheduleResult::Added
        );
        assert!(level.can_skip_tick(99));
        assert!(!level.can_skip_tick(100));

        assert_eq!(level.schedule(tick(0, 0, 50, 0, 1)), ScheduleResult::Added);
        assert!(level.can_skip_tick(49));
        assert!(!level.can_skip_tick(50));

        // Unpacking a chunk with an even earlier saved tick lowers the due threshold.
        let saved = SavedTick {
            kind: TickTypeId(1),
            pos: BlockPos::new(-16, 64, 0),
            delay: 20,
            priority: TickPriority::Normal,
        };
        level.remove_chunk(ChunkPos::new(-1, 0));
        level
            .add_chunk(ChunkPos::new(-1, 0), ChunkTicks::from_saved(vec![saved]))
            .unwrap();
        // Still packed, so future ticks before 50 remain skippable.
        assert!(level.can_skip_tick(49));
        level.unpack_chunk(ChunkPos::new(-1, 0), 10);
        assert!(level.can_skip_tick(29));
        assert!(!level.can_skip_tick(30));

        // Clearing all ticks empties the deadline index so even i64::MAX is skipped.
        level.clear_area(TickArea::new(
            BlockPos::new(-32, 64, 0),
            BlockPos::new(32, 64, 0),
        ));
        assert!(level.can_skip_tick(i64::MAX));
    }
    #[test]
    fn remove_recovers_fast_skip_within_at_most_one_scan() {
        let mut level = level();
        // Chunk (0, 0) (key 0) holds the earliest deadline at t=10; chunk (1, 0) at t=100.
        assert_eq!(level.schedule(tick(0, 0, 10, 0, 0)), ScheduleResult::Added);
        assert_eq!(
            level.schedule(tick(0, 16, 100, 0, 1)),
            ScheduleResult::Added
        );
        assert!(level.deadlines.has_due(10));

        // Removing the minimum-deadline chunk must never trigger future ticks or can_tick,
        // and after at most one future tick pass all remaining future ticks up to t=99 skip.
        level.remove_chunk(ChunkPos::new(0, 0)).unwrap();
        let mut ran = 0;
        level
            .tick(50, 10, |_| panic!("future chunk checked"), |_, _| ran += 1)
            .unwrap();
        assert_eq!(ran, 0);
        assert!(!level.deadlines.has_due(50));
        assert!(!level.deadlines.has_due(99));
        assert!(level.deadlines.has_due(100));

        // Same observable bound directly on DeadlineIndex, including removing a non-zero min key.
        let mut index = DeadlineIndex::default();
        index.put(1, 20);
        index.put(2, 200);
        index.put(3, 150);
        index.remove(1);
        if index.has_due(50) {
            let mut visited = 0usize;
            index.visit(|_, deadline| {
                visited += 1;
                *deadline <= 50
            });
            assert_eq!(visited, 2);
        }
        assert!(!index.has_due(149));
        assert!(index.has_due(150));
    }
    #[test]
    fn signed_i64_deadline_boundaries() {
        let mut level = level();
        assert!(!level.deadlines.has_due(i64::MIN));
        assert!(!level.deadlines.has_due(i64::MAX));

        // i64::MAX deadline is only due at i64::MAX.
        assert_eq!(
            level.schedule(tick(0, 0, i64::MAX, 0, 0)),
            ScheduleResult::Added
        );
        assert!(!level.deadlines.has_due(i64::MAX - 1));
        assert!(level.deadlines.has_due(i64::MAX));

        // Negative deadline and negative game_time.
        assert_eq!(
            level.schedule(tick(1, 16, -100, 0, 1)),
            ScheduleResult::Added
        );
        assert!(!level.deadlines.has_due(-101));
        assert!(level.deadlines.has_due(-100));

        // i64::MIN deadline is due at i64::MIN.
        assert_eq!(
            level.schedule(tick(2, 32, i64::MIN, 0, 2)),
            ScheduleResult::Added
        );
        assert!(level.deadlines.has_due(i64::MIN));

        let mut ran = Vec::new();
        level
            .tick(i64::MIN, 10, |_| true, |_, t| ran.push(t.kind.0))
            .unwrap();
        assert_eq!(ran, [2]);
        assert!(!level.deadlines.has_due(-101));
        assert!(level.deadlines.has_due(-100));

        ran.clear();
        level
            .tick(-100, 10, |_| true, |_, t| ran.push(t.kind.0))
            .unwrap();
        assert_eq!(ran, [1]);
        assert!(!level.deadlines.has_due(i64::MAX - 1));
        assert!(level.deadlines.has_due(i64::MAX));

        ran.clear();
        level
            .tick(i64::MAX, 10, |_| true, |_, t| ran.push(t.kind.0))
            .unwrap();
        assert_eq!(ran, [0]);
        assert!(!level.deadlines.has_due(i64::MAX));
    }
    #[test]
    #[ignore]
    fn benchmark_future_only_deadline_scans() {
        const WIDTH: i32 = 100;
        const CHUNKS: i32 = WIDTH * WIDTH;
        const GAME_TIME: i64 = 100;
        const STEPS_PER_SAMPLE: usize = 16_384;
        const REPEATS: usize = 7;

        let mut level = LevelTicks::default();
        for index in 0..CHUNKS {
            let pos = ChunkPos::new(index % WIDTH - WIDTH / 2, index / WIDTH - WIDTH / 2);
            level.add_chunk(pos, ChunkTicks::default()).unwrap();
            let future = ScheduledTick {
                kind: TickTypeId(0),
                pos: BlockPos::new(pos.x * 16, 64, pos.z * 16),
                trigger_tick: GAME_TIME + 100 + i64::from(index % 20),
                priority: TickPriority::Normal,
                sub_tick_order: i64::from(index),
            };
            assert_eq!(level.schedule(future), ScheduleResult::Added);
        }

        // Warmup
        for _ in 0..64 {
            level
                .tick(
                    GAME_TIME,
                    65_536,
                    |_| true,
                    |_, _| panic!("future tick ran"),
                )
                .unwrap();
        }

        let mut samples = Vec::with_capacity(REPEATS);
        for _ in 0..REPEATS {
            let mut can_tick_calls = 0usize;
            let start = std::time::Instant::now();
            for _ in 0..STEPS_PER_SAMPLE {
                level
                    .tick(
                        GAME_TIME,
                        65_536,
                        |_| {
                            can_tick_calls += 1;
                            true
                        },
                        |_, _| panic!("future tick ran"),
                    )
                    .unwrap();
            }
            let elapsed_ns = start.elapsed().as_secs_f64() * 1e9;
            assert_eq!(can_tick_calls, 0);
            assert_eq!(level.count(), CHUNKS as usize);
            samples.push(elapsed_ns / STEPS_PER_SAMPLE as f64);
        }

        let mut sorted = samples.clone();
        sorted.sort_unstable_by(f64::total_cmp);
        let median = sorted[REPEATS / 2];
        let mut deviations: Vec<f64> = samples.iter().map(|s| (s - median).abs()).collect();
        deviations.sort_unstable_by(f64::total_cmp);
        let mad = deviations[REPEATS / 2];
        let mad_pct = if median > 0.0 {
            (mad / median) * 100.0
        } else {
            0.0
        };
        println!(
            "future_only ({CHUNKS} chunks, {STEPS_PER_SAMPLE} steps/sample, {REPEATS} samples): median {median:.2} ns/step, MAD {mad:.2} ns/step, MAD/median {mad_pct:.2}%, samples={samples:?}"
        );
    }
    #[test]
    fn defer_marks_dequeue_dirty_removes_from_already_run_and_skips_due_budget() {
        let mut level = level();
        let mut t = tick(0, 0, 5, 0, 1);
        assert_eq!(level.schedule(t), ScheduleResult::Added);
        assert!(level.drain_dirty_chunks().any(|c| c == ChunkPos::new(0, 0)));
        // Polling marks the chunk dirty even when the tick is consumed without re-insert.
        level.begin_tick(5, 10, |_| true).unwrap();
        let polled = level.next_tick().unwrap().unwrap();
        assert_eq!(polled, t);
        assert!(level.drain_dirty_chunks().any(|c| c == ChunkPos::new(0, 0)));
        // Deferring removes the old copy from already_run and parks it without taking due slots.
        t.trigger_tick = 25;
        assert_eq!(level.defer(t), ScheduleResult::Added);
        assert!(level.drain_dirty_chunks().any(|c| c == ChunkPos::new(0, 0)));
        level.copy_area(TickArea::new(t.pos, t.pos), BlockPos::new(16, 0, 0));
        assert_eq!(
            level.chunk(ChunkPos::new(1, 0)).unwrap().queued()[..],
            [ScheduledTick {
                pos: BlockPos::new(16, 64, 0),
                trigger_tick: 25,
                sub_tick_order: 2,
                ..t
            }]
        );
        level.finish_tick().unwrap();
        let _ = level.drain_dirty_chunks().count();
        // Parked ticks take 0 due slots and do not dirty chunks on subsequent ticks until woken;
        // only the cloned copy in chunk (1, 0) runs at tick 30.
        let mut ran = 0;
        level.tick(30, 10, |_| true, |_, _| ran += 1).unwrap();
        assert_eq!(ran, 1);
        assert_eq!(
            level.drain_dirty_chunks().collect::<Vec<_>>(),
            [ChunkPos::new(1, 0)]
        );
        level.wake_deferred();
        level.tick(30, 10, |_| true, |_, _| ran += 1).unwrap();
        assert_eq!(ran, 2);
    }

    #[test]
    fn has_pending_tracks_unpacked_saved_ticks() {
        let pos = ChunkPos::new(0, 0);
        let block = BlockPos::new(3, 64, 5);
        let saved = SavedTick {
            kind: TickTypeId(7),
            pos: block,
            delay: 2,
            priority: TickPriority::Normal,
        };

        assert!(!ChunkTicks::default().has_pending());
        assert!(!ChunkTicks::from_saved(Vec::new()).has_pending());

        let mut chunk = ChunkTicks::from_saved(vec![saved]);
        assert!(chunk.has_pending());
        chunk.unpack(10);
        assert!(!chunk.has_pending());

        let mut level = LevelTicks::default();
        assert!(!level.has_pending(pos));
        level
            .add_chunk(pos, ChunkTicks::from_saved(vec![saved]))
            .unwrap();
        assert!(level.has_pending(pos));
        assert_eq!(
            level.schedule(ScheduledTick {
                kind: saved.kind,
                pos: block,
                trigger_tick: 15,
                priority: TickPriority::Normal,
                sub_tick_order: 1,
            }),
            ScheduleResult::Duplicate
        );

        level.unpack_chunk(pos, 10);
        assert!(!level.has_pending(pos));
        let mut ran = Vec::new();
        level
            .tick(12, 10, |_| true, |_, t| ran.push((t.pos, t.trigger_tick)))
            .unwrap();
        assert_eq!(ran, vec![(block, 12)]);
        assert_eq!(
            level.schedule(ScheduledTick {
                kind: saved.kind,
                pos: block,
                trigger_tick: 15,
                priority: TickPriority::Normal,
                sub_tick_order: 2,
            }),
            ScheduleResult::Added
        );
    }
}
