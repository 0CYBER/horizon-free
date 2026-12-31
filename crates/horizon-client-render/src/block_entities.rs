//! The world's block entities and the order they tick in: vanilla's
//! `Level.blockEntityTickers`, kept beside the block entity map so a tick
//! visits only the block entities that tick, in vanilla's order, instead of
//! scanning the whole map once per kind.
//!
//! The list follows `LevelChunk.updateBlockEntityTicker` and
//! `Level.tickBlockEntities`:
//! - a block entity whose block state has a ticker gets a slot at the end of
//!   the list (through `pendingBlockEntityTickers`, so a slot made during a
//!   tick first ticks on the next one);
//! - replacing the block entity at a position (`setBlockEntity`), or changing
//!   its block state to another state with a ticker, keeps its slot
//!   (`RebindableTickingBlockEntityWrapper.rebind`);
//! - removing it (`removeBlockEntity`), unloading its chunk
//!   (`clearAllBlockEntities`) or changing its state to one without a ticker
//!   (a jukebox losing its record) frees the slot; a later ticker there is
//!   appended again;
//! - a loaded chunk's block entities are added in the iteration order of its
//!   `Object2ObjectOpenHashMap<BlockPos, BlockEntity>`
//!   (`registerAllBlockEntitiesAfterLevelLoad`), filled in the order the chunk
//!   listed them.
//!
//! Which states tick is a table by state id, built by the game from the block
//! registry; whether a slot is made is decided when the slot is promoted at
//! the start of the next tick, from the block state then.
use crate::chunk::block_entity::{BlockEntity, ModContainer, ModEnergyBuffer, ModFluidTanks};
use crate::fast_hash::{FxHashMap, FxHashSet};
use horizon_mod_runtime::attachments::{Attachments, observer::AttachmentObserver};
#[cfg(test)]
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

mod carry;
mod revised;
pub use carry::Carried;

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
static NEXT_SIGN_REVISION: AtomicU64 = AtomicU64::new(1);

fn next_sign_revision() -> u64 {
    NEXT_SIGN_REVISION.fetch_add(1, Ordering::Relaxed)
}

/// Monotonic revision of the data signs and skulls draw from, owned by a [`BlockEntities`]
/// store.
/// Uses a process-wide counter so distinct worlds and dimension switches never collide.
struct SignRevision(u64);

impl Default for SignRevision {
    fn default() -> Self {
        Self(next_sign_revision())
    }
}

fn next_token() -> u64 {
    let mut token = NEXT_TOKEN.load(Ordering::Relaxed);
    loop {
        let next = token
            .checked_add(1)
            .expect("block entity token space exhausted");
        match NEXT_TOKEN.compare_exchange_weak(token, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return token,
            Err(current) => token = current,
        }
    }
}

/// Exclusive authority to return one instance taken from a block entity store.
/// Invalidated by removal, replacement, unloading, or the next ticker sweep.
/// Dropping it does not restore the instance; it cannot be cloned or forged.
pub struct BlockEntityLease {
    pos: Pos,
    token: u64,
    generation: u64,
}

pub type Pos = (i32, i32, i32);

/// How a block entity's ticker stands: a slot in `Level.blockEntityTickers`, one waiting for the
/// next promotion, or none. A transaction keeps it with a block entity it removes, so an abort
/// puts the same registration back instead of queueing a new one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TickerRegistration {
    /// Neither made nor pending.
    #[default]
    None,
    /// The slot it ticks in.
    Live(u32),
    /// The token of its pending entry.
    Pending(u32),
}

/// What a block state's block entity does each tick (`BlockState.getTicker`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ticking {
    /// No ticker, and the block has no block entity that could have one.
    #[default]
    No,
    /// A ticker.
    Yes,
    /// The block's block entity, but this state has no ticker (a jukebox
    /// without a record): a state change to it frees the slot.
    Idle,
}

#[derive(Default)]
pub struct BlockEntities {
    /// The level's chunk alias: a position at any alias names the block entity stored at
    /// the stored position.
    alias: horizon_core::chunk_alias::LevelAlias,
    map: revised::Revised,
    generations: FxHashMap<Pos, u64>,
    on_load: std::collections::VecDeque<(Pos, u64)>,
    on_load_enabled: bool,
    attachments: FxHashMap<Pos, Attachments>,
    attachment_observer: Option<Arc<dyn AttachmentObserver<BlockEntityIdentity>>>,
    /// While a transaction is open (`defer_retirement`): the maps of block entities it
    /// removed or replaced, still bound to their index entries, by position and generation.
    /// The root commit retires them (`publish_retirement`); an abort puts back the ones it
    /// restores (`put_back_attachments`) first.
    retiring: Option<Vec<(Pos, u64, Attachments)>>,
    /// `Level.blockEntityTickers`: positions and the slot each was given.
    tickers: Arc<Vec<(Pos, u32)>>,
    /// The live tickers that already warned their block entity's type is
    /// invalid for the block state at their position
    /// (`BoundTickingBlockEntity.loggedInvalidBlockState`, once per ticker
    /// until a valid tick resets it).
    invalid_warned: FxHashSet<(Pos, u32)>,
    /// When each live ticker joined the list
    /// ([`horizon_core::ticker_seq`], taken when its slot was requested in
    /// [`Self::add`]), aligned 1:1 with `tickers` so mid-pass wakes resume by
    /// list order even when `u32` slot IDs wrap, and so a ticker orders
    /// against moving pistons, whose ids are the same sequence. The Vec
    /// stays ascending: slots are promoted in request order.
    ticker_orders: Vec<u64>,
    /// `LevelChunk.tickersInLevel`: the live slot of each ticking position.
    live: FxHashMap<Pos, u32>,
    /// Positions that may need a slot, in the order vanilla would have made
    /// it (`pendingBlockEntityTickers`), each with a token and the ticker
    /// sequence of its request (kept for the slot promotion makes); decided
    /// at the next promotion from the block state then.
    added: Vec<(Pos, u32, u64)>,
    /// The token of each position's pending entry: an entry whose token is
    /// not here any more was cancelled.
    pending: FxHashMap<Pos, u32>,
    /// The live slots `cancel` freed, still in `tickers` until the next sweep: a removal an
    /// aborted transaction puts back takes its slot again from here.
    released: FxHashMap<Pos, u32>,
    /// The pending tokens `cancel` withdrew, still in `added` until the next promotion.
    withdrawn: FxHashMap<Pos, u32>,
    next_slot: u32,
    /// Whether a slot was freed since the list was last swept: otherwise
    /// every slot in it is still live, unless its block entity is `out`.
    freed: bool,
    /// Positions whose block entity `take` took and `put` has not brought
    /// back.
    out: FxHashMap<Pos, u64>,
    /// Positions a loaded chunk gave a new block entity over an old one: at
    /// the next tick their slot stays only if their block state ticks
    /// (`updateBlockEntityTicker`: rebind, or remove without a ticker).
    replaced: FxHashSet<Pos>,
    /// `Ticking` by block state id; empty until the game builds it.
    states: Arc<[Ticking]>,
    /// The containers of mod blocks' block entities, by block state id;
    /// built with `states`.
    mod_containers: FxHashMap<u32, Arc<ModContainer>>,
    /// The fluid tanks of mod blocks' block entities, by block state id;
    /// built with `states`, like the containers.
    mod_fluids: FxHashMap<u32, Arc<ModFluidTanks>>,
    /// State-aware native factory ownership. Shared across level snapshots;
    /// an empty slice means the declarations have not yet been compiled.
    stateful_entities: Arc<[bool]>,
    /// The energy buffers of mod blocks' block entities, by block state id;
    /// built with `states`, like the containers.
    mod_energy: FxHashMap<u32, Arc<ModEnergyBuffer>>,
    /// The positions of the mod block entities (`BlockEntity::Mod`) by chunk,
    /// for the renderer: the mesher lists block entities by their template,
    /// which leaves out a mod block whose template has none. One taken out
    /// (`take`) stays listed until `put` or `remove`.
    mods: FxHashMap<(i32, i32), FxHashSet<Pos>>,
    /// The positions of the block entities that draw a bounding box (structure and test
    /// instance blocks, `shows_box`), so a frame looks at them without scanning the map.
    /// Like `mods`, one taken out stays listed until `put` or `remove`.
    boxes: FxHashSet<Pos>,
    /// Positions by the kind a frame or a tick looks up (`listed`): a beacon's beam, a vault's
    /// item, a campfire, a brushable block, a shelf, and the spawners and potent sulfur a
    /// client ticks. One taken out stays in the set until `put` or `remove`; `listed` hides it
    /// while it is out of the map.
    listed: [FxHashSet<Pos>; LISTED_KINDS],
    /// Whether a brushable block was lent out to be changed since `settle_brushables`.
    brushables_lent: bool,
    /// Every block entity's position by chunk, including one taken out only until `take`
    /// unindexes it. Unloading a chunk reads this instead of the whole map.
    by_chunk: FxHashMap<(i32, i32), FxHashSet<Pos>>,
    /// The signs a player's editor is on (`SignBlockEntity.playerWhoMayEdit`
    /// set), so the level's tick checks those alone instead of every sign.
    sign_editors: FxHashSet<Pos>,
    asleep: FxHashSet<Pos>,
    /// A region's lent set records the net ticker slot changes per position for [`BlockEntities::take_back`].
    journal: Option<TickerJournal>,
    /// The level's set: positions whose block entity a region holds (lent out). Its slots stay in the ticking
    /// list, and a sweep must not take them for slots of removed block entities.
    lent: FxHashSet<Pos>,
    /// A region's set: the positions lent to it, for [`BlockEntities::take_back`] to release.
    borrowed: FxHashSet<Pos>,
    /// Cached awake subset of `tickers` with monotonic order keys, invalidated on change.
    awake_tickers: Option<Arc<Vec<(Pos, u32, u64)>>>,
    /// Monotonic counter bumped whenever any sleeping entity wakes so active loops pick it up.
    wake_epoch: u64,
    /// The block entities moving pistons carry, by the moving piston's
    /// position (`carry`): out of the map until they land.
    carried: FxHashMap<Pos, carry::Carried>,
    /// The block entity a player's break just removed, kept readable while that break's
    /// `block_drops` listeners run (`hold_broken`), and dropped after (`release_broken`).
    broken: Option<Broken>,
    /// The API snapshots a client's mod block entities are ticked with
    /// (`take_client_snapshots`), by position.
    client_snapshots: FxHashMap<Pos, ClientSnapshot>,
    /// Bumped whenever any [`BlockEntity::Sign`] or [`BlockEntity::Skull`] in `map` may have
    /// changed: what they show is drawn from their data.
    sign_revision: SignRevision,
}

/// Net ticker slot change for one position in a region's [`TickerJournal`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JournalOp {
    /// Ticker was added without a preceding cancel since lend.
    Add,
    /// Ticker was cancelled and not re-added.
    Cancel,
    /// Ticker was cancelled and then re-added (needs cancel before add on [`BlockEntities::take_back`]).
    CancelThenAdd,
}

/// Deduplicated, deterministic per-position ticker journal for a lent region.
#[derive(Default)]
struct TickerJournal {
    seq: u64,
    ops: FxHashMap<Pos, (u64, JournalOp)>,
}

impl TickerJournal {
    fn next_seq(&mut self) -> u64 {
        let s = self.seq;
        self.seq = self.seq.wrapping_add(1);
        s
    }

    fn record_add(&mut self, pos: Pos) {
        let seq = self.next_seq();
        match self.ops.get_mut(&pos) {
            Some((_, JournalOp::Add | JournalOp::CancelThenAdd)) => {}
            Some((s, op @ JournalOp::Cancel)) => {
                *s = seq;
                *op = JournalOp::CancelThenAdd;
            }
            None => {
                self.ops.insert(pos, (seq, JournalOp::Add));
            }
        }
    }

    fn record_cancel(&mut self, pos: Pos, borrowed: bool) {
        if borrowed {
            let seq = self.next_seq();
            self.ops.insert(pos, (seq, JournalOp::Cancel));
        } else {
            self.ops.remove(&pos);
        }
    }

    fn into_ordered(self) -> Vec<(Pos, JournalOp)> {
        let mut entries: Vec<(u64, Pos, JournalOp)> = self
            .ops
            .into_iter()
            .map(|(pos, (seq, op))| (seq, pos, op))
            .collect();
        entries.sort_unstable_by_key(|&(seq, _, _)| seq);
        entries.into_iter().map(|(_, pos, op)| (pos, op)).collect()
    }
}

/// A removed block entity held for the `block_drops` event of its break: its position, the
/// identity it had and its saved data, read before the removal took its `CustomName` away.
pub struct Broken {
    pub pos: Pos,
    pub generation: u64,
    pub data: horizon_core::nbt::Compound,
}

/// A client copy of a mod block entity as its client tick shows it to mods: made once for each
/// revision of the copy (an update merged into it is a new one), not once a tick.
pub struct ClientSnapshot {
    /// The copy's revision the snapshot was made from.
    pub revision: crate::chunk::block_entity::ModRevision,
    /// The snapshot, or `None` when that revision could not be made into one.
    pub entity: Option<mod_api::ModBlockEntity>,
}

/// Storage-owned identity passed to attachment residency observers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct BlockEntityIdentity {
    pub position: [i32; 3],
    pub generation: u64,
}

fn identity(pos: Pos, generations: &FxHashMap<Pos, u64>) -> BlockEntityIdentity {
    BlockEntityIdentity {
        position: [pos.0, pos.1, pos.2],
        generation: generations[&pos],
    }
}

fn retire_attachments(
    maps: &mut FxHashMap<Pos, Attachments>,
    observer: Option<&Arc<dyn AttachmentObserver<BlockEntityIdentity>>>,
    generations: &FxHashMap<Pos, u64>,
    pos: &Pos,
) {
    if let Some(previous) = maps.remove(pos) {
        if let Some(observer) = observer {
            observer.unload(identity(*pos, generations));
        }
        drop(previous);
    }
}

impl Drop for BlockEntities {
    fn drop(&mut self) {
        self.publish_retirement();
        self.unload_attachments();
    }
}

/// A structure or test instance block: the block entities whose box the frame may draw.
fn shows_box(entity: &BlockEntity) -> bool {
    matches!(
        entity,
        BlockEntity::StructureBlock(_) | BlockEntity::TestInstanceBlock(_)
    )
}

/// The block entities a frame or a tick looks at by kind, apart from the mesher's lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listed {
    Beacon,
    Vault,
    Campfire,
    /// Suspicious sand and gravel that may show an item: maps use them as terrain by the ten
    /// thousand, so those no one has brushed stay out. One lent out to be changed is listed
    /// whatever it holds, until [`BlockEntities::settle_brushables`].
    Brushable,
    Shelf,
    /// A client ticks spawners, trial spawners and vaults near the player, and potent sulfur
    /// everywhere it knows.
    Spawner,
    TrialSpawner,
    PotentSulfur,
    /// End gateways: the server's per-tick entity sweep looks for one of these blocks.
    EndGateway,
}

const LISTED_KINDS: usize = 9;

fn listed_kind(entity: &BlockEntity) -> Option<Listed> {
    match entity {
        BlockEntity::Beacon(_) => Some(Listed::Beacon),
        BlockEntity::Vault(_) => Some(Listed::Vault),
        BlockEntity::Campfire(_) => Some(Listed::Campfire),
        BlockEntity::Brushable(b) => {
            (b.item.is_some() && b.hit_direction.is_some()).then_some(Listed::Brushable)
        }
        BlockEntity::Shelf(_) => Some(Listed::Shelf),
        BlockEntity::Spawner(_) => Some(Listed::Spawner),
        BlockEntity::TrialSpawner(_) => Some(Listed::TrialSpawner),
        BlockEntity::PotentSulfur(_) => Some(Listed::PotentSulfur),
        BlockEntity::EndGateway(_) => Some(Listed::EndGateway),
        _ => None,
    }
}

/// Lists a brushable block whose data the caller may change: it can start showing an item.
fn note_lent_brushable(
    listed: &mut [FxHashSet<Pos>; LISTED_KINDS],
    lent: &mut bool,
    pos: Pos,
    entity: &BlockEntity,
) {
    if matches!(entity, BlockEntity::Brushable(_)) {
        *lent = true;
        listed[Listed::Brushable as usize].insert(pos);
    }
}

/// Keeps `pos` listed under the kind of `entity` alone (none: under no kind).
fn note_listed(drawn: &mut [FxHashSet<Pos>; LISTED_KINDS], pos: Pos, entity: Option<&BlockEntity>) {
    let kind = entity.and_then(listed_kind);
    for (index, set) in drawn.iter_mut().enumerate() {
        if kind.is_some_and(|kind| kind as usize == index) {
            set.insert(pos);
        } else {
            set.remove(&pos);
        }
    }
}

fn index_chunk(by_chunk: &mut FxHashMap<(i32, i32), FxHashSet<Pos>>, pos: Pos) {
    by_chunk.entry(chunk_of(pos)).or_default().insert(pos);
}

fn unindex_chunk(by_chunk: &mut FxHashMap<(i32, i32), FxHashSet<Pos>>, pos: &Pos) {
    let chunk = chunk_of(*pos);
    if let Some(set) = by_chunk.get_mut(&chunk) {
        set.remove(pos);
        if set.is_empty() {
            by_chunk.remove(&chunk);
        }
    }
}

fn forget_listed(drawn: &mut [FxHashSet<Pos>; LISTED_KINDS], pos: &Pos) {
    for set in drawn.iter_mut() {
        set.remove(pos);
    }
}

fn chunk_of((x, _, z): Pos) -> (i32, i32) {
    (x >> 4, z >> 4)
}

/// Takes `pos` out of its chunk's mod block entity set.
fn forget_mod(mods: &mut FxHashMap<(i32, i32), FxHashSet<Pos>>, pos: Pos) {
    let chunk = chunk_of(pos);
    if let Some(set) = mods.get_mut(&chunk) {
        set.remove(&pos);
        if set.is_empty() {
            mods.remove(&chunk);
        }
    }
}

impl std::ops::Deref for BlockEntities {
    type Target = FxHashMap<Pos, BlockEntity>;
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

impl<'a> IntoIterator for &'a BlockEntities {
    type Item = (&'a Pos, &'a BlockEntity);
    type IntoIter = std::collections::hash_map::Iter<'a, Pos, BlockEntity>;
    fn into_iter(self) -> Self::IntoIter {
        self.map.iter()
    }
}

/// `Vec3i.hashCode`.
fn java_hash((x, y, z): Pos) -> i32 {
    y.wrapping_add(z.wrapping_mul(31))
        .wrapping_mul(31)
        .wrapping_add(x)
}
/// `HashCommon.mix`.
fn mix(x: i32) -> usize {
    let h = (x as u32).wrapping_mul(0x9E37_79B9);
    (h ^ (h >> 16)) as usize
}

/// The order `values().forEach` visits a `new Object2ObjectOpenHashMap<>()`
/// keyed by these positions, put in this order (repeats keep their first
/// slot): open addressing with linear probing, a rehash to twice the size
/// past three quarters full, and iteration from the last slot down.
pub fn chunk_map_order(positions: impl IntoIterator<Item = Pos>) -> Vec<Pos> {
    // HashCommon.arraySize(16, .75f), and maxFill of each size.
    let mut slots: Vec<Option<Pos>> = vec![None; 32];
    let max_fill = |n: usize| (n * 3).div_ceil(4).min(n - 1);
    let mut size = 0;
    for p in positions {
        let mask = slots.len() - 1;
        let mut at = mix(java_hash(p)) & mask;
        let mut known = false;
        while let Some(k) = slots[at] {
            if k == p {
                known = true;
                break;
            }
            at = (at + 1) & mask;
        }
        if known {
            continue;
        }
        slots[at] = Some(p);
        // `if (size++ >= maxFill) rehash(arraySize(size + 1, f))`, which
        // puts the keys back from the last slot down.
        size += 1;
        if size > max_fill(slots.len()) {
            let n = ((size + 1) * 4).div_ceil(3).next_power_of_two();
            let old = std::mem::replace(&mut slots, vec![None; n]);
            for k in old.into_iter().rev().flatten() {
                let mut at = mix(java_hash(k)) & (n - 1);
                while slots[at].is_some() {
                    at = (at + 1) & (n - 1);
                }
                slots[at] = Some(k);
            }
        }
    }
    slots.into_iter().rev().flatten().collect()
}

impl BlockEntities {
    /// Give this store its level's chunk alias (`World::set_alias`).
    pub fn set_alias(&mut self, alias: horizon_core::chunk_alias::LevelAlias) {
        self.alias = alias;
    }
    /// The stored position a position names: itself, without an alias.
    #[inline(always)]
    pub fn stored(&self, pos: Pos) -> Pos {
        let (x, z) = self.alias.block(pos.0, pos.2);
        (x, pos.1, z)
    }
    /// Whether a block entity is stored at `pos` (or at the position it aliases).
    pub fn contains_key(&self, pos: &Pos) -> bool {
        self.map.contains_key(&self.stored(*pos))
    }
    /// Gameplay supplies its subscription decision; storage knows no hook identifiers.
    pub fn set_on_load_enabled(&mut self, enabled: bool) {
        self.on_load_enabled = enabled;
        if !enabled {
            self.on_load.clear();
        }
    }
    /// Whether any attachment notices remain, including possibly retired identities.
    pub fn has_pending_on_load(&self) -> bool {
        !self.on_load.is_empty()
    }
    /// Number of queued notices, including retired entries, at a drain boundary.
    pub fn pending_on_load_len(&self) -> usize {
        self.on_load.len()
    }
    /// Take a live notice from a bounded prefix, counting stale entries too.
    pub fn next_on_load_in_batch(&mut self, remaining: &mut usize) -> Option<(Pos, u64)> {
        while *remaining > 0 {
            *remaining -= 1;
            let (pos, generation) = self.on_load.pop_front()?;
            if self.generation(&pos) == Some(generation)
                && matches!(self.map.get(&pos), Some(BlockEntity::Mod(_)))
            {
                return Some((pos, generation));
            }
        }
        None
    }
    /// Take the next newly attached mod identity. Removed or replaced entries
    /// are stale and skipped; payload rewrites retain the queued generation.
    pub fn next_on_load(&mut self) -> Option<(Pos, u64)> {
        let mut remaining = self.on_load.len();
        self.next_on_load_in_batch(&mut remaining)
    }

    /// Runtime identity, retained while an entity is temporarily taken for its tick.
    pub fn generation(&self, pos: &Pos) -> Option<u64> {
        let pos = &self.stored(*pos);
        self.generations.get(pos).copied()
    }
    /// Restore the identity captured with an existing entity by a transaction.
    pub fn restore_generation(&mut self, pos: Pos, generation: u64) {
        let pos = self.stored(pos);
        assert!(self.map.contains_key(&pos));
        if self.generation(&pos) != Some(generation) {
            retire_attachments(
                &mut self.attachments,
                self.attachment_observer.as_ref(),
                &self.generations,
                &pos,
            );
            self.generations.insert(pos, generation);
        }
    }
    fn new_generation(&mut self, pos: Pos) {
        self.generations.insert(pos, next_token());
    }
    /// Bind this dimension's authoritative maps, including saved entries not yet read.
    pub fn observe_attachments(
        &mut self,
        observer: Arc<dyn AttachmentObserver<BlockEntityIdentity>>,
    ) {
        self.unload_attachments();
        for (pos, map) in &mut self.attachments {
            if map.has_index_entries() || map.has_index_binding() {
                let _ = observer.bind(identity(*pos, &self.generations), map);
            }
        }
        self.attachment_observer = Some(observer);
    }

    fn unload_attachments(&self) {
        if let Some(observer) = &self.attachment_observer {
            for pos in self.attachments.keys() {
                observer.unload(identity(*pos, &self.generations));
            }
        }
    }

    /// The client tick snapshots, lent for one pass over the tickers: give them back with
    /// `keep_client_snapshots`.
    pub fn take_client_snapshots(&mut self) -> FxHashMap<Pos, ClientSnapshot> {
        std::mem::take(&mut self.client_snapshots)
    }
    /// Takes back what `take_client_snapshots` lent, without the positions that no longer tick.
    pub fn keep_client_snapshots(&mut self, mut snapshots: FxHashMap<Pos, ClientSnapshot>) {
        snapshots.retain(|pos, _| self.live.contains_key(pos));
        self.client_snapshots = snapshots;
    }
    /// Whether the ticking table has been built.
    pub fn has_states(&self) -> bool {
        !self.states.is_empty()
    }
    pub fn set_states(&mut self, states: Vec<Ticking>) {
        self.states = states.into();
    }
    pub fn ticking(&self, state: u32) -> Ticking {
        self.states.get(state as usize).copied().unwrap_or_default()
    }
    pub fn set_mod_containers(&mut self, containers: FxHashMap<u32, Arc<ModContainer>>) {
        self.mod_containers = containers;
    }
    /// The container of a mod block's block entity in block state `state`.
    pub fn mod_container(&self, state: u32) -> Option<&Arc<ModContainer>> {
        self.mod_containers.get(&state)
    }
    pub fn set_mod_fluids(&mut self, fluids: FxHashMap<u32, Arc<ModFluidTanks>>) {
        self.mod_fluids = fluids;
    }
    /// The fluid tanks of a mod block's block entity in block state `state`.
    pub fn mod_fluids(&self, state: u32) -> Option<&Arc<ModFluidTanks>> {
        self.mod_fluids.get(&state)
    }
    pub fn set_stateful_entities(&mut self, states: Vec<bool>) {
        self.stateful_entities = states.into();
    }
    pub fn has_stateful_entity_table(&self) -> bool {
        !self.stateful_entities.is_empty()
    }
    pub fn stateful_entities(&self) -> Arc<[bool]> {
        self.stateful_entities.clone()
    }
    pub fn stateful_entity(&self, state: u32) -> bool {
        self.stateful_entities
            .get(state as usize)
            .copied()
            .unwrap_or(false)
    }
    pub fn set_mod_energy(&mut self, energy: FxHashMap<u32, Arc<ModEnergyBuffer>>) {
        self.mod_energy = energy;
    }
    /// The energy buffer of a mod block's block entity in block state `state`.
    pub fn mod_energy(&self, state: u32) -> Option<&Arc<ModEnergyBuffer>> {
        self.mod_energy.get(&state)
    }

    fn next(&mut self) -> u32 {
        let n = self.next_slot;
        self.next_slot = n.wrapping_add(1);
        n
    }
    /// A ticker may be made for `pos` now (`updateBlockEntityTicker`). Its
    /// join number is taken now, in request order, not at promotion: a
    /// ticker requested before a moving piston started moving joined
    /// `Level.blockEntityTickers` before it, though its slot is only made
    /// at the next promotion.
    fn add(&mut self, pos: Pos) {
        if let Some(journal) = self.journal.as_mut() {
            journal.record_add(pos);
        }
        let token = self.next();
        let joined = horizon_core::ticker_seq::next();
        self.pending.insert(pos, token);
        self.added.push((pos, token, joined));
    }
    /// Wakes the block entity at `pos` (or the position it aliases), if it sleeps.
    pub fn wake(&mut self, pos: &Pos) {
        let pos = &self.stored(*pos);
        if self.asleep.remove(pos) {
            self.awake_tickers = None;
            self.wake_epoch = self.wake_epoch.wrapping_add(1);
        }
    }
    fn wake_all(&mut self) {
        if !self.asleep.is_empty() {
            self.asleep.clear();
            self.awake_tickers = None;
            self.wake_epoch = self.wake_epoch.wrapping_add(1);
        }
    }
    /// `removeBlockEntityTicker`: no slot, made or pending.
    fn cancel(&mut self, pos: &Pos) {
        if let Some(journal) = self.journal.as_mut() {
            journal.record_cancel(*pos, self.borrowed.contains(pos));
        }
        self.wake(pos);
        if let Some(slot) = self.live.remove(pos) {
            self.freed = true;
            self.released.insert(*pos, slot);
            self.invalid_warned.remove(&(*pos, slot));
        }
        if let Some(token) = self.pending.remove(pos) {
            self.withdrawn.insert(*pos, token);
        }
    }

    /// The block entities each region's chunks hold, moved out into one set each (`regions` of them) with
    /// everything kept by their position, and copies of their slots, for the regions' ticks on threads of their
    /// own. A region's set keeps a journal of the slots it makes and frees; [`BlockEntities::take_back`] replays
    /// it here, so the tick list stays this set's.
    pub fn lend(
        &mut self,
        regions: usize,
        region_of: impl Fn(Pos) -> Option<usize>,
        scope: Option<&[(i32, i32)]>,
    ) -> Vec<BlockEntities> {
        let mut out: Vec<BlockEntities> = (0..regions)
            .map(|_| {
                let mut part = BlockEntities::default();
                part.states = self.states.clone();
                part.stateful_entities = self.stateful_entities.clone();
                part.mod_containers = self.mod_containers.clone();
                part.mod_fluids = self.mod_fluids.clone();
                part.mod_energy = self.mod_energy.clone();
                part.attachment_observer = self.attachment_observer.clone();
                part.on_load_enabled = self.on_load_enabled;
                part.alias = self.alias.clone();
                part.next_slot = self.next_slot;
                part.journal = Some(TickerJournal::default());
                part
            })
            .collect();
        // Each region's share of the ticking list, in the list's order: without it a region's ticks would find
        // nothing to tick.
        let mut tickers: Vec<(Vec<(Pos, u32)>, Vec<u64>)> =
            (0..regions).map(|_| (Vec::new(), Vec::new())).collect();
        for (&(pos, slot), &order) in self.tickers.iter().zip(&self.ticker_orders) {
            if let Some(r) = region_of(pos).filter(|&r| r < regions) {
                tickers[r].0.push((pos, slot));
                tickers[r].1.push(order);
            }
        }
        for (r, (list, orders)) in tickers.into_iter().enumerate() {
            out[r].tickers = Arc::new(list);
            out[r].ticker_orders = orders;
        }
        // Sleepers leave with their regions below.
        self.awake_tickers = None;
        // Each region's map at its size from the start: a block entity is about a kilobyte, and a map that grew
        // as they came moved every one of them again each time.
        // The block entities that go: with a `scope` (the chunks a restricted split can reach) found by chunk, not
        // by walking the whole map.
        let moving: Vec<Pos> = match scope {
            Some(chunks) => chunks
                .iter()
                .filter_map(|chunk| self.by_chunk.get(chunk))
                .flatten()
                .copied()
                .filter(|pos| region_of(*pos).is_some_and(|r| r < regions))
                .collect(),
            None => self
                .map
                .keys()
                .copied()
                .filter(|pos| region_of(*pos).is_some_and(|r| r < regions))
                .collect(),
        };
        let mut sizes = vec![0usize; regions];
        for pos in &moving {
            if let Some(r) = region_of(*pos) {
                sizes[r] += 1;
            }
        }
        for (r, n) in sizes.into_iter().enumerate() {
            out[r].map.reserve(n);
        }
        // The slots made but not yet decided on go with their block entities: the server's tick would drop them
        // as their block entity is not in its map, and the region's tick would never make them.
        for (pos, token, order) in std::mem::take(&mut self.added) {
            match region_of(pos).filter(|&r| r < regions) {
                Some(r) => out[r].added.push((pos, token, order)),
                None => self.added.push((pos, token, order)),
            }
        }
        for pos in moving {
            let Some((entity, revision)) = self.map.take(&pos) else {
                continue;
            };
            let r = region_of(pos).expect("extracted for its region");
            out[r].borrowed.insert(pos);
            self.lent.insert(pos);
            if let Some(&slot) = self.live.get(&pos) {
                out[r].live.insert(pos, slot);
            }
            if let Some(&token) = self.pending.get(&pos) {
                out[r].pending.insert(pos, token);
            }
            if let Some(attached) = self.attachments.remove(&pos) {
                out[r].attachments.insert(pos, attached);
            }
            let part = &mut out[r];
            if let Some(generation) = self.generations.remove(&pos) {
                part.generations.insert(pos, generation);
            }
            if let Some(snapshot) = self.client_snapshots.remove(&pos) {
                part.client_snapshots.insert(pos, snapshot);
            }
            unindex_chunk(&mut self.by_chunk, &pos);
            index_chunk(&mut part.by_chunk, pos);
            forget_listed(&mut self.listed, &pos);
            note_listed(&mut part.listed, pos, Some(&entity));
            part.map.put(pos, entity, revision);
        }
        self.on_load.retain(|&(pos, generation)| {
            if let Some(r) = region_of(pos).filter(|&r| r < regions) {
                out[r].on_load.push_back((pos, generation));
                false
            } else {
                true
            }
        });
        for (pos, carried) in self.carried.extract_if(|pos, _| region_of(*pos).is_some()) {
            out[region_of(pos).expect("extracted for its region")]
                .carried
                .insert(pos, carried);
        }
        for pos in self.asleep.extract_if(|p| region_of(*p).is_some()) {
            if let Some(r) = region_of(pos) {
                out[r].asleep.insert(pos);
            }
        }
        for pos in self.replaced.extract_if(|p| region_of(*p).is_some()) {
            if let Some(r) = region_of(pos) {
                out[r].replaced.insert(pos);
            }
        }
        for pos in self.boxes.extract_if(|p| region_of(*p).is_some()) {
            if let Some(r) = region_of(pos) {
                out[r].boxes.insert(pos);
            }
        }
        for pos in self.sign_editors.extract_if(|p| region_of(*p).is_some()) {
            if let Some(r) = region_of(pos) {
                out[r].sign_editors.insert(pos);
            }
        }
        for (chunk, set) in self.mods.iter_mut() {
            for pos in set.extract_if(|p| region_of(*p).is_some()) {
                if let Some(r) = region_of(pos) {
                    out[r].mods.entry(*chunk).or_default().insert(pos);
                }
            }
        }
        self.mods.retain(|_, set| !set.is_empty());
        out
    }

    /// A region's set from [`BlockEntities::lend`] back: its block entities and what is kept by their position,
    /// and the slots its ticks made and freed, in the order they did.
    ///
    /// The set that takes may be another region's (a merge: `absorb_region`). It did not lend these block entities,
    /// so it keeps them as borrowed from the level, and it makes slots for the ones that tick in `region` and have
    /// none here: a region's slots from its own lend are in no journal.
    pub fn take_back(&mut self, mut region: BlockEntities) {
        let taker_is_region = self.journal.is_some();
        for pos in region.borrowed.drain() {
            if !self.lent.remove(&pos) && taker_is_region {
                self.borrowed.insert(pos);
            }
        }
        let ticking: Vec<Pos> = region.live.keys().copied().collect();
        self.map.absorb(&mut region.map);
        self.generations.extend(region.generations.drain());
        self.attachments.extend(region.attachments.drain());
        self.on_load.append(&mut region.on_load);
        self.out.extend(region.out.drain());
        self.replaced.extend(region.replaced.drain());
        self.asleep.extend(region.asleep.drain());
        self.awake_tickers = None;
        self.boxes.extend(region.boxes.drain());
        self.sign_editors.extend(region.sign_editors.drain());
        self.carried.extend(region.carried.drain());
        self.client_snapshots
            .extend(region.client_snapshots.drain());
        self.brushables_lent |= region.brushables_lent;
        for (all, part) in self.listed.iter_mut().zip(&mut region.listed) {
            all.extend(part.drain());
        }
        for (chunk, positions) in region.by_chunk.drain() {
            self.by_chunk.entry(chunk).or_default().extend(positions);
        }
        for (chunk, set) in region.mods.drain() {
            self.mods.entry(chunk).or_default().extend(set);
        }
        if let Some(journal) = region.journal.take() {
            for (pos, op) in journal.into_ordered() {
                match op {
                    JournalOp::Add => self.add(pos),
                    JournalOp::Cancel => self.cancel(&pos),
                    JournalOp::CancelThenAdd => {
                        self.cancel(&pos);
                        self.add(pos);
                    }
                }
            }
        }
        // What ticked there and has no slot or pending one here (a part lent by another region, then absorbed, or
        // a region that went home before the one it lent a part to): a new slot, decided at the next promotion.
        for pos in ticking {
            if !self.live.contains_key(&pos) && !self.pending.contains_key(&pos) {
                self.add(pos);
            }
        }
    }

    /// Attachment map for a live block entity.
    pub fn attachments_mut(
        &mut self,
        pos: Pos,
    ) -> Option<&mut horizon_mod_runtime::attachments::Attachments> {
        let pos = self.stored(pos);
        // Identity survives a temporary take and retires on removal or an
        // abandoned-lease sweep, exactly like attachment ownership.
        if !self.generations.contains_key(&pos) {
            return None;
        }
        let map = self.attachments.entry(pos).or_default();
        if let Some(observer) = &self.attachment_observer
            && !map.has_index_binding()
        {
            let _ = observer.bind(identity(pos, &self.generations), map);
        }
        Some(map)
    }
    /// The attachment map of the block entity at `pos`, if it has one.
    pub fn attachments(&self, pos: Pos) -> Option<&horizon_mod_runtime::attachments::Attachments> {
        let pos = self.stored(pos);
        self.attachments.get(&pos)
    }
    /// Puts the attachment map of the live block entity at `pos` back as `data`, or removes it
    /// where it had none: a transaction's abort.
    pub fn set_attachments(
        &mut self,
        pos: Pos,
        data: Option<horizon_mod_runtime::attachments::Attachments>,
    ) {
        let pos = self.stored(pos);
        match data {
            Some(data) => self.restore_attachments(pos, data),
            None => {
                retire_attachments(
                    &mut self.attachments,
                    self.attachment_observer.as_ref(),
                    &self.generations,
                    &pos,
                );
            }
        }
    }
    /// Retires the map of the block entity leaving `pos`: at once, or, while a transaction
    /// defers retirement, kept bound until it closes.
    fn retire(&mut self, pos: Pos) {
        if let Some(retiring) = &mut self.retiring {
            if let (Some(map), Some(&generation)) =
                (self.attachments.remove(&pos), self.generations.get(&pos))
            {
                retiring.push((pos, generation, map));
            }
            return;
        }
        retire_attachments(
            &mut self.attachments,
            self.attachment_observer.as_ref(),
            &self.generations,
            &pos,
        );
    }
    /// From now until `publish_retirement`, a block entity that goes keeps its map bound to
    /// its index entries: the root transaction opened, and only its commit publishes what it
    /// removed.
    pub fn defer_retirement(&mut self) {
        self.retiring.get_or_insert_default();
    }
    /// Whether a transaction is open: between `defer_retirement` and `publish_retirement`.
    pub fn defers_retirement(&self) -> bool {
        self.retiring.is_some()
    }
    /// Retires every map kept since `defer_retirement`, and stops deferring: the root
    /// transaction closed. What an abort did not put back goes: those of block entities a
    /// committed transaction removed, and those of block entities an aborted one made.
    pub fn publish_retirement(&mut self) {
        for (pos, generation, map) in self.retiring.take().into_iter().flatten() {
            if let Some(observer) = &self.attachment_observer {
                observer.unload(BlockEntityIdentity {
                    position: [pos.0, pos.1, pos.2],
                    generation,
                });
            }
            drop(map);
        }
    }
    /// Gives the block entity of `generation` that stands at `pos` again the map it went with
    /// in this transaction, as it was then, still bound: a removed block entity a later write
    /// in the same transaction put back.
    pub fn reattach_retired(&mut self, pos: Pos, generation: u64) {
        let pos = self.stored(pos);
        if self.generation(&pos) != Some(generation) || self.attachments.contains_key(&pos) {
            return;
        }
        let Some(retiring) = &mut self.retiring else {
            return;
        };
        if let Some(at) = retiring
            .iter()
            .position(|(p, g, _)| *p == pos && *g == generation)
        {
            let (_, _, map) = retiring.swap_remove(at);
            self.attachments.insert(pos, map);
        }
    }
    /// Puts the attachment map of the block entity at `pos` back as a transaction kept it,
    /// `data`, for the block entity of `generation` that stands there again: the very map it
    /// had, still bound, where it went in this transaction, so its index entries never left.
    pub fn put_back_attachments(
        &mut self,
        pos: Pos,
        generation: Option<u64>,
        data: Option<horizon_mod_runtime::attachments::Attachments>,
    ) {
        let pos = self.stored(pos);
        let kept = self.retiring.as_mut().and_then(|retiring| {
            let at = retiring
                .iter()
                .position(|(p, g, _)| *p == pos && Some(*g) == generation)?;
            Some(retiring.swap_remove(at).2)
        });
        match (kept, data) {
            (Some(mut map), Some(data)) if self.generation(&pos) == generation => {
                map.replace_contents(data);
                if let Some(current) = self.attachments.insert(pos, map) {
                    // A map the transaction made for the same block entity after it went:
                    // never bound apart from this one, which holds the index entries.
                    drop(current);
                }
            }
            (Some(map), _) => {
                if let (Some(observer), Some(generation)) = (&self.attachment_observer, generation)
                {
                    observer.unload(BlockEntityIdentity {
                        position: [pos.0, pos.1, pos.2],
                        generation,
                    });
                }
                drop(map);
                self.set_attachments(pos, None);
            }
            (None, data) => self.set_attachments(pos, data),
        }
    }
    /// Attachment maps in a loaded chunk, for a save snapshot.
    pub fn chunk_attachments(
        &self,
        x: i32,
        z: i32,
    ) -> Vec<(Pos, horizon_mod_runtime::attachments::Attachments)> {
        self.attachments
            .iter()
            .filter(|(p, _)| p.0 >> 4 == x && p.2 >> 4 == z)
            .map(|(p, data)| (*p, data.clone()))
            .collect()
    }
    /// Attachment maps in the given chunks, grouped by chunk for a save batch:
    /// one pass over the map, keeping each chunk's map order.
    pub fn chunk_attachments_by_chunk(
        &self,
        chunks: &FxHashSet<(i32, i32)>,
    ) -> FxHashMap<(i32, i32), Vec<(Pos, horizon_mod_runtime::attachments::Attachments)>> {
        let mut grouped: FxHashMap<(i32, i32), Vec<_>> = FxHashMap::default();
        for (p, data) in &self.attachments {
            let key = (p.0 >> 4, p.2 >> 4);
            if chunks.contains(&key) {
                grouped.entry(key).or_default().push((*p, data.clone()));
            }
        }
        grouped
    }
    /// Restore a loaded block entity's attachment map.
    pub fn restore_attachments(
        &mut self,
        pos: Pos,
        data: horizon_mod_runtime::attachments::Attachments,
    ) {
        if self.map.contains_key(&pos) || self.out.contains_key(&pos) {
            let map = self.attachments.entry(pos).or_default();
            map.replace_contents(data);
            if let Some(observer) = &self.attachment_observer
                && map.has_index_entries()
                && !map.has_index_binding()
            {
                let _ = observer.bind(identity(pos, &self.generations), map);
            }
        }
    }
    /// Whether any mod block entity is in the map: until one is, a block change
    /// never looks one up (`LevelAccess::has_mod_block_entity`).
    pub fn has_mods(&self) -> bool {
        !self.mods.is_empty()
    }
    /// The structure and test instance blocks (a frame draws their boxes), in no order.
    pub fn boxes(&self) -> impl Iterator<Item = (&Pos, &BlockEntity)> {
        self.boxes
            .iter()
            .filter_map(|pos| Some((pos, self.map.get(pos)?)))
    }
    /// The block entities of `kind`, in no order, without scanning the map. One `take` took out
    /// stays in the set until `put` or `remove`, and is skipped here while it is out.
    pub fn listed(&self, kind: Listed) -> impl Iterator<Item = (&Pos, &BlockEntity)> {
        self.listed[kind as usize]
            .iter()
            .filter_map(|pos| Some((pos, self.map.get(pos)?)))
    }
    /// Takes the brushable blocks lent out since the last call off their list again, but for
    /// those that now show an item. A frame calls it before it draws them.
    pub fn settle_brushables(&mut self) {
        if std::mem::take(&mut self.brushables_lent) {
            let map = &self.map;
            // One taken out of the map is noted again when it is put back.
            self.listed[Listed::Brushable as usize].retain(|pos| {
                map.get(pos)
                    .is_none_or(|entity| listed_kind(entity).is_some())
            });
        }
    }
    /// Keeps `pos` listed in `boxes` exactly while `entity` shows a box.
    fn note_box(&mut self, pos: Pos, entity: Option<&BlockEntity>) {
        if entity.is_some_and(shows_box) {
            self.boxes.insert(pos);
        } else {
            self.boxes.remove(&pos);
        }
    }
    /// The mod block entities within `radius` blocks of `x`, `z` (by chunk, so
    /// far ones are skipped whole; the caller checks each distance).
    pub fn mods_near(&self, x: f64, z: f64, radius: f64) -> impl Iterator<Item = &Pos> {
        let far = move |c: i32, at: f64| {
            let lo = f64::from(c) * 16.0;
            let hi = lo + 16.0;
            at < lo - radius || at > hi + radius
        };
        self.mods
            .iter()
            .filter(move |((cx, cz), _)| !far(*cx, x) && !far(*cz, z))
            .flat_map(|(_, set)| set)
    }
    /// The mod block entities of chunk `chunk`, in no order; one taken out is
    /// listed too.
    pub fn mods_in(&self, chunk: (i32, i32)) -> impl Iterator<Item = &Pos> {
        self.mods.get(&chunk).into_iter().flatten()
    }
    /// The positions of the block entities in `chunk` (`LevelChunk.getBlockEntities`), in no
    /// order; one taken out for its tick is not among them until `put`.
    pub fn in_chunk(&self, chunk: (i32, i32)) -> impl Iterator<Item = &Pos> {
        self.by_chunk.get(&chunk).into_iter().flatten()
    }
    /// `SignBlockEntity.playerWhoMayEdit` of the sign at `pos`.
    pub fn sign_editor(&self, pos: &Pos) -> Option<u128> {
        let pos = &self.stored(*pos);
        match self.map.get(pos) {
            Some(BlockEntity::Sign(sign)) => sign.allowed_editor,
            _ => None,
        }
    }
    /// Revision bumped whenever any sign or skull in this store may have changed.
    pub fn sign_revision(&self) -> u64 {
        self.sign_revision.0
    }
    #[inline]
    fn bump_sign_revision(&mut self) {
        self.sign_revision.0 = next_sign_revision();
    }
    /// `SignBlockEntity.setAllowedPlayerEditor`: the one player whose editor
    /// is on the sign at `pos`, or `None` for nobody's.
    pub fn set_sign_editor(&mut self, pos: Pos, who: Option<u128>) {
        let pos = self.stored(pos);
        let Some(BlockEntity::Sign(sign)) = self.map.get_mut(&pos) else {
            return;
        };
        sign.allowed_editor = who;
        self.sign_revision.0 = next_sign_revision();
        if who.is_some() {
            self.sign_editors.insert(pos);
        } else {
            self.sign_editors.remove(&pos);
        }
    }
    /// The positions of the signs a player's editor is on, in no order.
    pub fn sign_editors(&self) -> impl Iterator<Item = &Pos> {
        self.sign_editors.iter()
    }
    /// Drops `pos` from the signs an editor is on, for a sign that is gone or
    /// no longer holds one. `set_sign_editor` keeps the list itself.
    pub fn forget_sign_editor(&mut self, pos: Pos) {
        let pos = self.stored(pos);
        self.sign_editors.remove(&pos);
    }
    /// Keeps `pos` listed in `sign_editors` exactly while `entity` holds an
    /// editor, as `note_box` does for the boxes.
    fn note_sign_editor(&mut self, pos: Pos, entity: &BlockEntity) {
        if matches!(entity, BlockEntity::Sign(sign) if sign.allowed_editor.is_some()) {
            self.sign_editors.insert(pos);
        } else {
            self.sign_editors.remove(&pos);
        }
    }
    /// `LevelChunk.getBlockEntity`: the block entity at `pos`, if any.
    pub fn get(&self, pos: &Pos) -> Option<&BlockEntity> {
        let pos = &self.stored(*pos);
        self.map.get(pos)
    }
    /// What a save of the block entity at `pos` may key its output on: a new
    /// value after every change, or chance of one (each `&mut` it lends).
    /// `pos` may name any alias: it is mapped to its stored position.
    pub fn revision(&self, pos: &Pos) -> Option<u64> {
        self.map.revision(&self.stored(*pos))
    }
    pub fn get_mut(&mut self, pos: &Pos) -> Option<&mut BlockEntity> {
        let pos = &self.stored(*pos);
        self.wake(pos);
        let entity = self.map.get_mut(pos)?;
        if matches!(entity, BlockEntity::Sign(_) | BlockEntity::Skull(_)) {
            self.sign_revision.0 = next_sign_revision();
        }
        note_lent_brushable(&mut self.listed, &mut self.brushables_lent, *pos, entity);
        Some(entity)
    }
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&Pos, &mut BlockEntity)> {
        self.wake_all();
        self.bump_sign_revision();
        let (listed, lent) = (&mut self.listed, &mut self.brushables_lent);
        self.map
            .iter_mut()
            .inspect(|(pos, entity)| note_lent_brushable(listed, lent, **pos, entity))
    }
    /// Every block entity, read-only and without the revision bumps `iter_mut`
    /// makes: the shared state dump enumerates them without waking anything.
    pub fn entries(&self) -> impl Iterator<Item = (&Pos, &BlockEntity)> {
        self.map.iter()
    }
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut BlockEntity> {
        self.iter_mut().map(|(_, entity)| entity)
    }
    pub fn sleep(&mut self, pos: Pos) {
        let pos = self.stored(pos);
        if self.map.contains_key(&pos) && self.asleep.insert(pos) {
            self.awake_tickers = None;
        }
    }
    pub fn is_asleep(&self, pos: &Pos) -> bool {
        let pos = &self.stored(*pos);
        self.asleep.contains(pos)
    }
    /// Whether any block entity sleeps (a cheap gate for scans that wake them).
    pub fn any_asleep(&self) -> bool {
        !self.asleep.is_empty()
    }
    /// Wakes the block entity directly below `pos`: a hopper sleeping there
    /// reads the container above it, so a change up here is a change for it.
    pub fn wake_below(&mut self, pos: &Pos) {
        self.wake(&(pos.0, pos.1 - 1, pos.2));
    }
    /// Wakes the hoppers a block entity at `pos` can reach: the one below reads
    /// it, and one beside may be fed by it (a feeder reads the receiver's
    /// `tickedGameTime`, so the receiver must keep ticking). Positions wrap: a
    /// server's menu with no block is kept at `i32::MIN`, which has no neighbour.
    fn wake_neighbours(&mut self, pos: &Pos) {
        for (dx, dy, dz) in [(0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)] {
            self.wake(&(
                pos.0.wrapping_add(dx),
                pos.1.wrapping_add(dy),
                pos.2.wrapping_add(dz),
            ));
        }
    }
    fn replace_taken(&mut self, pos: Pos) {
        if self.out.remove(&pos).is_some() {
            self.replaced.insert(pos);
        }
    }
    /// `LevelChunk.setBlockEntity` (+ `addAndRegisterBlockEntity`): a new
    /// block entity may get a slot. One of the same type rewrites it in
    /// place (a jukebox taking a disc, `/data merge block`), where vanilla
    /// loads into the existing object (`loadWithComponents`), so its slot,
    /// generation and attachments stay. A replacement of another type is a
    /// new instance: the old one is removed (generation and attachments
    /// retired), and its slot stays only while the block state at `pos`
    /// ticks, decided at the next promotion as `updateBlockEntityTicker`
    /// rebinds or drops the ticker.
    pub fn insert(&mut self, pos: Pos, entity: BlockEntity) -> Option<BlockEntity> {
        let pos = self.stored(pos);
        self.insert_impl(pos, entity, false)
    }
    /// Attach a different instance, even when its type matches the old
    /// instance: the old one is removed as above. Payload-only writes use
    /// `insert` and retain their identity instead.
    pub fn replace(&mut self, pos: Pos, entity: BlockEntity) -> Option<BlockEntity> {
        let pos = self.stored(pos);
        self.insert_impl(pos, entity, true)
    }
    fn insert_impl(
        &mut self,
        pos: Pos,
        entity: BlockEntity,
        replace_identity: bool,
    ) -> Option<BlockEntity> {
        let new_is_mod = matches!(entity, BlockEntity::Mod(_));
        let new_has_text = matches!(entity, BlockEntity::Sign(_) | BlockEntity::Skull(_));
        let same_type = |old: &BlockEntity| match (old, &entity) {
            (BlockEntity::Mod(old), BlockEntity::Mod(new)) => old.id() == new.id(),
            (old, new) => std::mem::discriminant(old) == std::mem::discriminant(new),
        };
        let new_identity = replace_identity || !self.map.get(&pos).is_some_and(same_type);
        if new_identity {
            self.retire(pos);
            self.new_generation(pos);
        }
        self.replace_taken(pos);
        let new_box = shows_box(&entity);
        self.note_sign_editor(pos, &entity);
        note_listed(&mut self.listed, pos, Some(&entity));
        self.wake(&pos);
        self.wake_neighbours(&pos);
        index_chunk(&mut self.by_chunk, pos);
        let old = self.map.insert(pos, entity);
        if new_identity && old.is_some() {
            // `setBlockEntity` removed the old instance: its ticker slot is
            // decided by the block state at the next promotion, as a loaded
            // chunk's replacement is (`replaced`).
            self.replaced.insert(pos);
        }
        if new_has_text || matches!(old, Some(BlockEntity::Sign(_) | BlockEntity::Skull(_))) {
            self.bump_sign_revision();
        }
        if self.on_load_enabled && new_identity && new_is_mod {
            self.on_load.push_back((pos, self.generations[&pos]));
        }
        if old.is_none() {
            self.add(pos);
        }
        if new_box {
            self.boxes.insert(pos);
        } else {
            self.boxes.remove(&pos);
        }
        if new_is_mod {
            self.mods.entry(chunk_of(pos)).or_default().insert(pos);
        } else {
            forget_mod(&mut self.mods, pos);
        }
        old
    }
    /// The block entity at `pos`, made by `make` when there is none.
    pub fn get_or_insert_with(
        &mut self,
        pos: Pos,
        make: impl FnOnce() -> BlockEntity,
    ) -> &mut BlockEntity {
        let pos = self.stored(pos);
        let absent = !self.map.contains_key(&pos);
        if absent {
            self.replace_taken(pos);
            self.retire(pos);
            self.new_generation(pos);
            forget_mod(&mut self.mods, pos);
            self.boxes.remove(&pos);
            self.add(pos);
        }
        self.wake(&pos);
        self.wake_neighbours(&pos);
        index_chunk(&mut self.by_chunk, pos);
        let entity = self.map.get_or_insert_with(pos, make);
        if absent && matches!(entity, BlockEntity::Mod(_)) {
            if self.on_load_enabled {
                self.on_load.push_back((pos, self.generations[&pos]));
            }
            self.mods.entry(chunk_of(pos)).or_default().insert(pos);
        }
        if absent && shows_box(entity) {
            self.boxes.insert(pos);
        }
        if absent {
            note_listed(&mut self.listed, pos, Some(entity));
        }
        note_lent_brushable(&mut self.listed, &mut self.brushables_lent, pos, entity);
        if matches!(entity, BlockEntity::Sign(_) | BlockEntity::Skull(_)) {
            self.sign_revision.0 = next_sign_revision();
        }
        entity
    }
    /// Keep `data`, the saved data (with its `CustomName`) of the block entity just removed from
    /// `pos`, where it had `generation`, readable through [`Self::broken`] until
    /// [`Self::release_broken`]. The map and the generations do not know it: a handle to it
    /// answers reads, and nothing else. One slot: a second hold replaces the first. Listeners of
    /// the event it serves read through a shared host and cannot start another break, so the two
    /// do not nest today; a hook that could would hold per break instead.
    pub fn hold_broken(&mut self, pos: Pos, generation: u64, data: horizon_core::nbt::Compound) {
        let pos = self.stored(pos);
        self.broken = Some(Broken {
            pos,
            generation,
            data,
        });
    }
    /// The data [`Self::hold_broken`] holds, if it is that of the block entity at `pos` with
    /// `generation`.
    pub fn broken(&self, pos: &Pos, generation: u64) -> Option<&Broken> {
        let pos = &self.stored(*pos);
        self.broken
            .as_ref()
            .filter(|held| held.pos == *pos && held.generation == generation)
    }
    /// The generation of the block entity held at `pos`, if any.
    pub fn broken_generation(&self, pos: &Pos) -> Option<u64> {
        let pos = &self.stored(*pos);
        self.broken
            .as_ref()
            .filter(|held| held.pos == *pos)
            .map(|held| held.generation)
    }
    /// Drop the held data: every handle to it is stale from now on.
    pub fn release_broken(&mut self) {
        self.broken = None;
    }
    /// The ticker registration of the block entity at `pos` (any alias of it): tickers are
    /// registered at the stored position.
    pub fn ticker_registration(&self, pos: &Pos) -> TickerRegistration {
        let pos = &self.stored(*pos);
        if let Some(&slot) = self.live.get(pos) {
            TickerRegistration::Live(slot)
        } else if let Some(&token) = self.pending.get(pos) {
            TickerRegistration::Pending(token)
        } else {
            TickerRegistration::None
        }
    }
    /// Puts back a block entity a transaction removed from `pos` as it was: its `generation` and
    /// its ticker as `ticker` kept it, while that slot or pending entry is still in the lists;
    /// a new one where it isn't, as `insert` makes. Nothing else is queued: no load notice, as
    /// the block entity never left for anyone outside the aborted transaction.
    pub fn restore_removed(
        &mut self,
        pos: Pos,
        entity: BlockEntity,
        generation: u64,
        ticker: TickerRegistration,
    ) {
        // Kept at the stored position, whichever alias the transaction journaled.
        let pos = self.stored(pos);
        let is_mod = matches!(entity, BlockEntity::Mod(_));
        let shown = shows_box(&entity);
        self.replace_taken(pos);
        self.note_sign_editor(pos, &entity);
        note_listed(&mut self.listed, pos, Some(&entity));
        index_chunk(&mut self.by_chunk, pos);
        self.map.insert(pos, entity);
        self.generations.insert(pos, generation);
        match ticker {
            TickerRegistration::None => {}
            TickerRegistration::Live(slot) if self.released.get(&pos) == Some(&slot) => {
                self.released.remove(&pos);
                self.live.insert(pos, slot);
                // The slot never left `tickers`; drop the awake cache all the same.
                self.awake_tickers = None;
            }
            TickerRegistration::Pending(token) if self.withdrawn.get(&pos) == Some(&token) => {
                self.withdrawn.remove(&pos);
                self.pending.insert(pos, token);
            }
            _ => self.add(pos),
        }
        if shown {
            self.boxes.insert(pos);
        } else {
            self.boxes.remove(&pos);
        }
        if is_mod {
            self.mods.entry(chunk_of(pos)).or_default().insert(pos);
        } else {
            forget_mod(&mut self.mods, pos);
        }
    }
    /// `LevelChunk.removeBlockEntity`: the block entity and its slot.
    pub fn remove(&mut self, pos: &Pos) -> Option<BlockEntity> {
        let pos = &self.stored(*pos);
        self.out.remove(pos);
        self.retire(*pos);
        self.generations.remove(pos);
        self.wake(pos);
        self.cancel(pos);
        let removed = self.map.remove(pos);
        if matches!(removed, Some(BlockEntity::Sign(_) | BlockEntity::Skull(_))) {
            self.bump_sign_revision();
        }
        unindex_chunk(&mut self.by_chunk, pos);
        forget_mod(&mut self.mods, *pos);
        self.boxes.remove(pos);
        forget_listed(&mut self.listed, pos);
        self.sign_editors.remove(pos);
        removed
    }
    /// The block entity at `pos`, out of the map for a while: its slot stays
    /// for `put` to bring it back (a tick working on it).
    pub fn take(&mut self, pos: &Pos) -> Option<(BlockEntityLease, BlockEntity)> {
        let pos = &self.stored(*pos);
        self.wake(pos);
        let entity = self.map.remove(pos)?;
        if matches!(entity, BlockEntity::Sign(_) | BlockEntity::Skull(_)) {
            self.bump_sign_revision();
        }
        unindex_chunk(&mut self.by_chunk, pos);
        let token = next_token();
        self.out.insert(*pos, token);
        let generation = self.generations[pos];
        Some((
            BlockEntityLease {
                pos: *pos,
                token,
                generation,
            },
            entity,
        ))
    }
    /// Re-key a live lease when an intentional state change keeps the instance.
    /// Ordinary removal still revokes it; a retired or foreign lease cannot re-key.
    pub fn rekey(&mut self, pos: &Pos, lease: &mut BlockEntityLease) -> bool {
        let pos = &self.stored(*pos);
        if lease.pos != *pos
            || self.out.get(pos) != Some(&lease.token)
            || self.generation(pos) != Some(lease.generation)
        {
            return false;
        }
        lease.token = next_token();
        self.out.insert(*pos, lease.token);
        true
    }
    /// Return the taken instance in its slot; false if its lease was retired.
    pub fn put(&mut self, lease: BlockEntityLease, entity: BlockEntity) -> bool {
        let pos = lease.pos;
        if self.out.get(&pos) != Some(&lease.token)
            || self.generation(&pos) != Some(lease.generation)
        {
            return false;
        }
        self.out.remove(&pos);
        self.wake(&pos);
        if matches!(entity, BlockEntity::Mod(_)) {
            self.mods.entry(chunk_of(pos)).or_default().insert(pos);
        }
        self.note_box(pos, Some(&entity));
        note_listed(&mut self.listed, pos, Some(&entity));
        self.note_sign_editor(pos, &entity);
        let has_text = matches!(entity, BlockEntity::Sign(_) | BlockEntity::Skull(_));
        index_chunk(&mut self.by_chunk, pos);
        let old = self.map.insert(pos, entity);
        if has_text || matches!(old, Some(BlockEntity::Sign(_) | BlockEntity::Skull(_))) {
            self.bump_sign_revision();
        }
        if old.is_none() && !self.live.contains_key(&pos) && !self.pending.contains_key(&pos) {
            self.add(pos);
        }
        true
    }
    fn retire_taken(&mut self, mut gone: impl FnMut(&Pos) -> bool) {
        let mut out = std::mem::take(&mut self.out);
        out.retain(|pos, _| {
            if gone(pos) {
                self.remove(pos);
                false
            } else {
                true
            }
        });
        self.out = out;
    }
    /// [`Self::retain`] for unloading chunks: removes the block entities at
    /// the positions `gone` names and changes none it keeps, so those that
    /// sleep stay asleep (a moving player unloads chunks most ticks).
    pub fn unload(&mut self, mut gone: impl FnMut(&Pos) -> bool) {
        self.carried.retain(|p, _| !gone(p));
        let asleep = std::mem::take(&mut self.asleep);
        // A sign that goes moves the sign revision; the kept ones are not
        // lent out, so they keep theirs.
        let sign_dropped = self
            .map
            .iter()
            .any(|(p, e)| matches!(e, BlockEntity::Sign(_) | BlockEntity::Skull(_)) && gone(p));
        let dropped = self.map.retain_keys(|p| !gone(p));
        self.forget_dropped(&dropped);
        if sign_dropped {
            self.bump_sign_revision();
        }
        self.retire_taken(gone);
        self.asleep = asleep;
        let map = &self.map;
        self.asleep.retain(|p| map.contains_key(p));
        self.awake_tickers = None;
    }
    /// Removes the block entities `keep` refuses, and their slots
    /// (`clearAllBlockEntities` of unloaded chunks).
    pub fn retain(&mut self, keep: impl FnMut(&Pos, &mut BlockEntity) -> bool) {
        self.retain_impl(keep, true);
    }
    fn retain_impl(
        &mut self,
        mut keep: impl FnMut(&Pos, &mut BlockEntity) -> bool,
        may_mutate_kept: bool,
    ) {
        self.wake_all();
        let (live, pending, freed, attachments) = (
            &mut self.live,
            &mut self.pending,
            &mut self.freed,
            &mut self.attachments,
        );
        let (mods, boxes, listed) = (&mut self.mods, &mut self.boxes, &mut self.listed);
        let lent = &mut self.brushables_lent;
        let by_chunk = &mut self.by_chunk;
        let generations = &mut self.generations;
        let observer = self.attachment_observer.as_ref();
        let sign_editors = &mut self.sign_editors;
        let mut text_changed = false;
        self.map.retain(|p, e| {
            let had_text = matches!(e, BlockEntity::Sign(_) | BlockEntity::Skull(_));
            let kept = keep(p, e);
            if had_text && (!kept || may_mutate_kept) {
                text_changed = true;
            }
            if !kept {
                retire_attachments(attachments, observer, generations, p);
                generations.remove(p);
                *freed |= live.remove(p).is_some();
                pending.remove(p);
                forget_mod(mods, *p);
                boxes.remove(p);
                forget_listed(listed, p);
                unindex_chunk(by_chunk, p);
                sign_editors.remove(p);
            } else if matches!(e, BlockEntity::Sign(_) | BlockEntity::Skull(_)) && may_mutate_kept {
                text_changed = true;
            }
            if kept && may_mutate_kept {
                note_lent_brushable(listed, lent, *p, e);
            }
            kept
        });
        if text_changed {
            self.bump_sign_revision();
        }
    }
    /// What [`Self::unload`] forgets of the block entities it dropped from the map.
    fn forget_dropped(&mut self, dropped: &[Pos]) {
        for p in dropped {
            retire_attachments(
                &mut self.attachments,
                self.attachment_observer.as_ref(),
                &self.generations,
                p,
            );
            self.generations.remove(p);
            self.freed |= self.live.remove(p).is_some();
            self.pending.remove(p);
            forget_mod(&mut self.mods, *p);
            self.boxes.remove(p);
            forget_listed(&mut self.listed, p);
            unindex_chunk(&mut self.by_chunk, p);
            self.sign_editors.remove(p);
        }
    }
    /// [`Self::unload`] of the block entities in `chunks`, reading theirs alone ([`Self::by_chunk`])
    /// rather than every block entity of the world. The same block entities go, with the same of
    /// what they hold, and those that sleep elsewhere stay asleep.
    pub fn unload_chunks(&mut self, chunks: &[(i32, i32)]) {
        let set: FxHashSet<(i32, i32)> = chunks.iter().copied().collect();
        let gone = |p: &Pos| set.contains(&chunk_of(*p));
        self.carried.retain(|p, _| !gone(p));
        let positions: Vec<Pos> = set
            .iter()
            .filter_map(|chunk| self.by_chunk.get(chunk))
            .flatten()
            .copied()
            .collect();
        let mut removed_text = false;
        for p in &positions {
            let Some(removed) = self.map.remove(p) else {
                continue;
            };
            removed_text |= matches!(removed, BlockEntity::Sign(_) | BlockEntity::Skull(_));
            retire_attachments(
                &mut self.attachments,
                self.attachment_observer.as_ref(),
                &self.generations,
                p,
            );
            self.generations.remove(p);
            self.freed |= self.live.remove(p).is_some();
            self.pending.remove(p);
            forget_mod(&mut self.mods, *p);
            self.boxes.remove(p);
            forget_listed(&mut self.listed, p);
            unindex_chunk(&mut self.by_chunk, p);
            self.sign_editors.remove(p);
            self.wake(p);
        }
        if removed_text {
            self.bump_sign_revision();
        }
        self.retire_taken(gone);
    }
    /// Gives back, table by table, room far above what each holds ([`horizon_core::room`]).
    pub fn trim(&mut self) {
        self.map.trim();
        horizon_core::room::map(&mut self.generations);
        horizon_core::room::map(&mut self.by_chunk);
        // Not `live`: `take_back`'s fallback registers tickers in its iteration order.
        let need = self.asleep.len();
        horizon_core::room::set(&mut self.asleep, need);
        let need = self.ticker_orders.len();
        horizon_core::room::vec(&mut self.ticker_orders, need);
    }
    /// Gives back the room the tables kept from a larger view.
    pub fn shrink_to_fit(&mut self) {
        self.map.shrink_to_fit();
        self.generations.shrink_to_fit();
        self.by_chunk.shrink_to_fit();
        self.live.shrink_to_fit();
        self.asleep.shrink_to_fit();
        self.ticker_orders.shrink_to_fit();
    }
    pub fn clear(&mut self) {
        self.unload_attachments();
        self.generations.clear();
        self.on_load.clear();
        self.attachments.clear();
        self.map.clear();
        self.by_chunk.clear();
        self.mods.clear();
        self.boxes.clear();
        for set in &mut self.listed {
            set.clear();
        }
        self.sign_editors.clear();
        self.wake_all();
        self.awake_tickers = None;
        self.tickers = Arc::default();
        self.ticker_orders.clear();
        self.live.clear();
        self.added.clear();
        self.pending.clear();
        self.released.clear();
        self.withdrawn.clear();
        self.out.clear();
        self.lent.clear();
        self.replaced.clear();
        self.carried.clear();
        self.client_snapshots.clear();
        self.freed = false;
        self.bump_sign_revision();
    }
    /// A loaded or generated chunk's block entities, in the order the chunk
    /// lists them; they tick in its block entity map's order
    /// (`registerAllBlockEntitiesAfterLevelLoad`). One replacing an entity
    /// already at its position (`LevelChunk.setBlockEntity`) drops that one;
    /// its slot is decided by the block state at the next tick.
    pub fn load_chunk(&mut self, entities: Vec<(Pos, BlockEntity)>) {
        let order = chunk_map_order(entities.iter().map(|(p, _)| *p));
        let mut touched_sign = false;
        for (p, e) in entities {
            self.replace_taken(p);
            retire_attachments(
                &mut self.attachments,
                self.attachment_observer.as_ref(),
                &self.generations,
                &p,
            );
            self.new_generation(p);
            self.wake(&p);
            let new_is_mod = matches!(e, BlockEntity::Mod(_));
            let new_has_text = matches!(e, BlockEntity::Sign(_) | BlockEntity::Skull(_));
            self.note_box(p, Some(&e));
            note_listed(&mut self.listed, p, Some(&e));
            self.note_sign_editor(p, &e);
            index_chunk(&mut self.by_chunk, p);
            let old = self.map.insert(p, e);
            touched_sign |=
                new_has_text || matches!(old, Some(BlockEntity::Sign(_) | BlockEntity::Skull(_)));
            if old.is_some() {
                self.replaced.insert(p);
            }
            if new_is_mod {
                self.mods.entry(chunk_of(p)).or_default().insert(p);
            } else {
                forget_mod(&mut self.mods, p);
            }
        }
        if touched_sign {
            self.bump_sign_revision();
        }
        for p in order {
            if self.on_load_enabled && matches!(self.map.get(&p), Some(BlockEntity::Mod(_))) {
                self.on_load.push_back((p, self.generations[&p]));
            }
            self.add(p);
        }
    }
    /// `LevelChunk.setBlockState` on a block entity's position, from state
    /// `old` to `new`: a ticker made, kept or dropped.
    pub fn state_changed(&mut self, pos: Pos, old: u32, new: u32) {
        let pos = self.stored(pos);
        self.wake(&pos);
        self.wake_neighbours(&pos);
        if self.states.is_empty() || !self.map.contains_key(&pos) {
            return;
        }
        match self.ticking(new) {
            // A new ticker, unless one was made or is pending (rebound).
            Ticking::Yes => {
                if self.ticking(old) != Ticking::Yes && !self.live.contains_key(&pos) {
                    self.add(pos);
                }
            }
            Ticking::Idle => self.cancel(&pos),
            // Another block: the game removes or replaces the block entity.
            Ticking::No => {}
        }
    }
    /// The start of `Level.tickBlockEntities`: pending slots join the list
    /// and freed ones leave it. `state` reads the block state at a position.
    /// Returns the slots to tick, in order; check each with `is_live` before
    /// ticking it, as the ticks before it can free it.
    pub fn tickers(&mut self, state: impl Fn(Pos) -> u32) -> Arc<Vec<(Pos, u32)>> {
        // Every entry `added` held leaves it now, the withdrawn ones with it.
        self.withdrawn.clear();
        let mut tickers_changed = false;
        for (pos, token, order) in std::mem::take(&mut self.added) {
            if self.pending.get(&pos) != Some(&token) {
                continue;
            }
            self.pending.remove(&pos);
            if self.live.contains_key(&pos)
                || !self.map.contains_key(&pos)
                || self.ticking(state(pos)) != Ticking::Yes
            {
                continue;
            }
            let slot = self.next();
            self.live.insert(pos, slot);
            Arc::make_mut(&mut self.tickers).push((pos, slot));
            self.ticker_orders.push(order);
            tickers_changed = true;
            // A region's slot made here is made in the level's set too when the region goes home.
            if let Some(journal) = self.journal.as_mut() {
                journal.record_add(pos);
            }
        }
        for pos in std::mem::take(&mut self.replaced) {
            if self.live.contains_key(&pos) && self.ticking(state(pos)) != Ticking::Yes {
                self.cancel(&pos);
            }
        }
        if !std::mem::take(&mut self.freed) && self.out.is_empty() {
            if tickers_changed {
                self.awake_tickers = None;
            }
            return Arc::clone(&self.tickers);
        }
        self.retire_taken(|_| true);
        self.freed = false;
        let (live, map, lent, orders) = (
            &mut self.live,
            &self.map,
            &self.lent,
            &mut self.ticker_orders,
        );
        let mut read = 0usize;
        let mut write = 0usize;
        Arc::make_mut(&mut self.tickers).retain(|(p, slot)| {
            let order = orders[read];
            read += 1;
            let mine = live.get(p) == Some(slot);
            if mine && !map.contains_key(p) && !lent.contains(p) {
                live.remove(p);
            }
            // A lent block entity is in a region's map, not this one: its slot stays.
            let keep = mine && (map.contains_key(p) || lent.contains(p));
            if keep {
                orders[write] = order;
                write += 1;
            }
            keep
        });
        self.ticker_orders.truncate(write);
        self.awake_tickers = None;
        // The freed slots left the list with the sweep.
        self.released.clear();
        if !self.invalid_warned.is_empty() {
            let live = &self.live;
            self.invalid_warned
                .retain(|(pos, slot)| live.get(pos) == Some(slot));
        }
        Arc::clone(&self.tickers)
    }
    /// Monotonic counter bumped whenever any sleeping entity wakes (`wake` / `wake_all`).
    pub fn wake_epoch(&self) -> u64 {
        self.wake_epoch
    }
    /// Awake subset of already-promoted ticker slots `(pos, slot, order)`, cached until tickers or sleep set changes.
    /// Does not promote pending slots, so it is safe to call mid-pass after a wake.
    pub fn awake_ticker_slots(&mut self) -> Arc<Vec<(Pos, u32, u64)>> {
        if let Some(cached) = &self.awake_tickers {
            return Arc::clone(cached);
        }
        let awake: Arc<Vec<(Pos, u32, u64)>> = Arc::new(
            self.tickers
                .iter()
                .zip(self.ticker_orders.iter())
                .filter(|((pos, _), _)| !self.asleep.contains(pos))
                .map(|(&(pos, slot), &order)| (pos, slot, order))
                .collect(),
        );
        self.awake_tickers = Some(Arc::clone(&awake));
        awake
    }
    /// Promotes pending slots via [`Self::tickers`] and returns [`Self::awake_ticker_slots`].
    pub fn awake_tickers(&mut self, state: impl Fn(Pos) -> u32) -> Arc<Vec<(Pos, u32, u64)>> {
        let _ = self.tickers(state);
        self.awake_ticker_slots()
    }
    /// The index in [`Self::ticker_slots`] of the first ticker promoted after the one of `order`
    /// (an order from [`Self::awake_ticker_slots`]): where a pass resumes once a wake has made
    /// its awake list stale. Slot ids wrap; orders don't.
    pub fn ticker_index_after(&self, order: u64) -> usize {
        self.ticker_orders.partition_point(|&o| o <= order)
    }
    /// The ticker list as it stands, without promoting pending slots.
    pub fn ticker_slots(&self) -> Arc<Vec<(Pos, u32)>> {
        Arc::clone(&self.tickers)
    }
    /// When the live ticker `ticker` joined the list, as a
    /// [`horizon_core::ticker_seq`] number (a moving piston's `id` is one),
    /// taken when its slot was requested. A scan of the ticker list: for the
    /// rare pass that must order one ticker against the moving pistons.
    pub fn ticker_order(&self, ticker: (Pos, u32)) -> Option<u64> {
        if self.live.get(&ticker.0) != Some(&ticker.1) {
            return None;
        }
        let idx = self.tickers.iter().position(|slot| *slot == ticker)?;
        self.ticker_orders.get(idx).copied()
    }
    /// The block entity still bound to a slot from [`Self::tickers`]. Its
    /// position is already the stored one. A removed slot stays invalid even
    /// if another block entity has since been placed at the same position.
    pub fn live_entity(&self, (pos, slot): (Pos, u32)) -> Option<&BlockEntity> {
        if self.live.get(&pos) != Some(&slot) {
            return None;
        }
        self.map.get(&pos)
    }
    /// Whether a slot from `tickers` still ticks.
    pub fn is_live(&self, ticker: (Pos, u32)) -> bool {
        self.live_entity(ticker).is_some()
    }
    /// Frees the slot at `pos` (the block entity stays).
    pub fn forget(&mut self, pos: &Pos) {
        let pos = &self.stored(*pos);
        self.cancel(pos);
    }
    /// `BoundTickingBlockEntity.tick`'s once-only invalid-state warning:
    /// true only the first time this live ticker is reported invalid (a
    /// removed or replaced ticker warns afresh under its own slot).
    pub fn warn_invalid_once(&mut self, ticker: (Pos, u32)) -> bool {
        self.invalid_warned.insert(ticker)
    }
    /// A valid tick resets the warning (`loggedInvalidBlockState = false`),
    /// so the next invalid state warns again.
    pub fn clear_invalid_warned(&mut self, ticker: (Pos, u32)) {
        self.invalid_warned.remove(&ticker);
    }
}

#[cfg(test)]
mod attachment_tests;

#[cfg(test)]
mod lease_tests;

#[cfg(test)]
mod revision_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn hopper() -> BlockEntity {
        BlockEntity::Chest(vec![None; 5])
    }
    /// States: 0 air, 1 ticks, 2 idle.
    fn level() -> BlockEntities {
        let mut b = BlockEntities::default();
        b.set_states(vec![Ticking::No, Ticking::Yes, Ticking::Idle]);
        b
    }
    fn order(b: &mut BlockEntities, states: &HashMap<Pos, u32>) -> Vec<Pos> {
        b.tickers(|p| states.get(&p).copied().unwrap_or(0))
            .iter()
            .map(|(p, _)| *p)
            .collect()
    }

    /// `BoundTickingBlockEntity.loggedInvalidBlockState`: one warning per
    /// live ticker, reset by a valid tick, fresh again for a new slot.
    #[test]
    fn an_invalid_state_warns_once_per_ticker() {
        let mut b = level();
        let states: HashMap<Pos, u32> = [((1, 64, 1), 1)].into();
        b.insert((1, 64, 1), hopper());
        let ticker = b.tickers(|p| states.get(&p).copied().unwrap_or(0))[0];
        assert!(b.warn_invalid_once(ticker));
        assert!(!b.warn_invalid_once(ticker));
        b.clear_invalid_warned(ticker);
        assert!(b.warn_invalid_once(ticker));
        b.forget(&(1, 64, 1));
        assert!(b.warn_invalid_once(ticker), "a freed slot warns afresh");
    }

    #[test]
    fn a_restored_removal_keeps_its_ticker_and_queues_nothing() {
        let mut b = level();
        b.set_on_load_enabled(true);
        let states: HashMap<Pos, u32> = [((1, 64, 1), 1), ((2, 64, 1), 1)].into();
        let ticking = (1, 64, 1);
        let modded = (2, 64, 1);
        b.insert(ticking, hopper());
        b.insert(modded, BlockEntity::Mod(Box::default()));
        assert_eq!(order(&mut b, &states), vec![ticking, modded]);
        while b.next_on_load().is_some() {}
        for _ in 0..50 {
            for pos in [ticking, modded] {
                let generation = b.generation(&pos).unwrap();
                let ticker = b.ticker_registration(&pos);
                let entity = b.remove(&pos).unwrap();
                b.restore_removed(pos, entity, generation, ticker);
                assert_eq!(b.generation(&pos), Some(generation));
                assert_eq!(b.ticker_registration(&pos), ticker);
            }
        }
        assert!(b.added.is_empty(), "no ticker queued");
        assert_eq!(b.pending_on_load_len(), 0, "no load notice queued");
        assert_eq!(
            order(&mut b, &states),
            vec![ticking, modded],
            "the same slots, in order"
        );

        // One still pending gets its pending entry back, not a second one.
        let fresh = (3, 64, 1);
        b.insert(fresh, hopper());
        let generation = b.generation(&fresh).unwrap();
        let ticker = b.ticker_registration(&fresh);
        assert!(matches!(ticker, TickerRegistration::Pending(_)));
        let entity = b.remove(&fresh).unwrap();
        b.restore_removed(fresh, entity, generation, ticker);
        assert_eq!(b.ticker_registration(&fresh), ticker);
        assert_eq!(b.added.len(), 1);
        let states: HashMap<Pos, u32> = [(ticking, 1), (modded, 1), (fresh, 1)].into();
        assert_eq!(order(&mut b, &states), vec![ticking, modded, fresh]);

        // Once its slot is swept, a restored block entity gets a new one at the end.
        let generation = b.generation(&ticking).unwrap();
        let ticker = b.ticker_registration(&ticking);
        let entity = b.remove(&ticking).unwrap();
        assert_eq!(order(&mut b, &states), vec![modded, fresh]);
        b.restore_removed(ticking, entity, generation, ticker);
        assert_eq!(order(&mut b, &states), vec![modded, fresh, ticking]);
    }

    /// A ticker's join number is taken when its slot is requested, not when
    /// promotion makes it: a moving piston that starts (taking the next
    /// number) between two requests orders between them, though both slots
    /// are only made at the next promotion.
    #[test]
    fn ticker_order_is_taken_at_request_not_at_promotion() {
        let mut b = level();
        let states: HashMap<Pos, u32> = [((1, 64, 1), 1), ((2, 64, 1), 1)].into();
        let state = |p: Pos| states.get(&p).copied().unwrap_or(0);
        b.insert((1, 64, 1), hopper());
        let piston_between = horizon_core::ticker_seq::next();
        b.insert((2, 64, 1), hopper());
        let slot = |b: &BlockEntities, p: Pos| {
            b.ticker_slots()
                .iter()
                .find(|(q, _)| *q == p)
                .map(|&(_, s)| s)
                .unwrap()
        };
        let _ = b.tickers(state);
        let first = b.ticker_order(((1, 64, 1), slot(&b, (1, 64, 1)))).unwrap();
        let second = b.ticker_order(((2, 64, 1), slot(&b, (2, 64, 1)))).unwrap();
        assert!(first < piston_between && piston_between < second);

        // A removed ticker's order goes with it; a later one joins at the end.
        let gone = ((1, 64, 1), slot(&b, (1, 64, 1)));
        b.remove(&(1, 64, 1));
        assert_eq!(b.ticker_order(gone), None);
        let _ = b.tickers(state);
        b.insert((1, 64, 1), hopper());
        let _ = b.tickers(state);
        let rejoined = b.ticker_order(((1, 64, 1), slot(&b, (1, 64, 1)))).unwrap();
        assert!(rejoined > second);
    }

    #[test]
    fn generations_follow_identity_not_position_or_tick_storage() {
        let mut b = level();
        let p = (1, 64, 1);
        b.get_or_insert_with(p, hopper);
        let first = b.generation(&p).unwrap();
        b.insert(p, hopper()); // Same-type payload load, as /data does.
        assert_eq!(b.generation(&p), Some(first));
        let (lease, taken) = b.take(&p).unwrap();
        assert_eq!(b.generation(&p), Some(first));
        assert!(b.put(lease, taken));
        assert_eq!(b.generation(&p), Some(first));
        b.insert(
            p,
            BlockEntity::Mod(Box::new(crate::chunk::block_entity::ModBlockEntity::new(
                "test:other".into(),
                Default::default(),
            ))),
        );
        let replaced = b.generation(&p).unwrap();
        assert_ne!(replaced, first);
        b.remove(&p);
        assert_eq!(b.generation(&p), None);
        b.insert(p, hopper());
        let recreated = b.generation(&p).unwrap();
        assert_ne!(recreated, replaced);
        b.unload(|pos| *pos == p);
        assert_eq!(b.generation(&p), None);
        b.load_chunk(vec![(p, hopper())]);
        let loaded = b.generation(&p).unwrap();
        assert_ne!(loaded, recreated);
        b.load_chunk(vec![(p, hopper())]);
        assert_ne!(b.generation(&p), Some(loaded));
        let before_clear = b.generation(&p).unwrap();
        b.clear();
        assert_eq!(b.generation(&p), None);
        b.insert(p, hopper());
        assert_ne!(b.generation(&p), Some(before_clear));
        let mut another = level();
        another.insert(p, hopper());
        assert_ne!(b.generation(&p), another.generation(&p));
    }

    /// A region's block entities go out with their slots and come back with the slots its tick made and freed.
    #[test]
    fn lent_block_entities_come_back_with_their_slot_changes() {
        let mut b = level();
        let states: HashMap<Pos, u32> = [((1, 64, 1), 1), ((17, 64, 1), 1)].into_iter().collect();
        for pos in states.keys() {
            b.insert(*pos, hopper());
        }
        assert_eq!(order(&mut b, &states).len(), 2);
        // Two regions: chunk 0 and chunk 1.
        let mut parts = b.lend(2, |p| Some((p.0 >> 4) as usize), None);
        assert!(b.is_empty());
        assert_eq!(parts[0].len(), 1);
        assert_eq!(order(&mut parts[1], &states), vec![(17, 64, 1)]);
        // Region 0's tick removes its block entity and region 1's places another.
        parts[0].remove(&(1, 64, 1));
        parts[1].insert((18, 64, 2), hopper());
        for part in parts {
            b.take_back(part);
        }
        let now: HashMap<Pos, u32> = [((17, 64, 1), 1), ((18, 64, 2), 1)].into_iter().collect();
        let mut got = order(&mut b, &now);
        got.sort();
        assert_eq!(got, vec![(17, 64, 1), (18, 64, 2)]);
        assert_eq!(b.len(), 2);
    }

    /// A region that absorbs another (a merge) takes its block entities with their slots, the ones it was lent
    /// with included, and the level gets them back from the absorber whichever region goes home first.
    #[test]
    fn a_region_absorbed_by_another_hands_over_the_slots_it_was_lent() {
        let (a, b) = ((1, 64, 1), (17, 64, 1));
        let states: HashMap<Pos, u32> = [(a, 1), (b, 1)].into_iter().collect();
        let mut level = level();
        level.insert(a, hopper());
        level.insert(b, hopper());
        assert_eq!(order(&mut level, &states).len(), 2);
        let mut parts = level.lend(2, |p| Some((p.0 >> 4) as usize), None);
        let absorbed = parts.pop().unwrap();
        let mut absorber = parts.pop().unwrap();
        absorber.take_back(absorbed);
        let mut got = order(&mut absorber, &states);
        got.sort();
        assert_eq!(
            got,
            [a, b],
            "the absorber ticks the absorbed region's block entity"
        );
        assert!(
            absorber
                .tickers(|p| states[&p])
                .iter()
                .all(|t| absorber.is_live(*t))
        );
        // The absorber goes home: the level holds both, each with one live slot, and lends nothing out any more.
        level.take_back(absorber);
        assert!(level.lent.is_empty(), "no position stays lent");
        let mut got = order(&mut level, &states);
        got.sort();
        assert_eq!(got, [a, b]);
        assert!(
            level
                .tickers(|p| states[&p])
                .iter()
                .all(|t| level.is_live(*t))
        );
    }

    /// Repeated chunk churn and region merges keep the per-region ticker journal bounded to active/borrowed
    /// positions while preserving every live block entity accurately on landing.
    #[test]
    fn repeated_merges_and_churn_keep_block_entity_journal_bounded() {
        let (borrowed_a, borrowed_b) = ((1, 64, 1), (17, 64, 1));
        let mut states: HashMap<Pos, u32> =
            [(borrowed_a, 1), (borrowed_b, 1)].into_iter().collect();
        let mut level = level();
        level.insert(borrowed_a, hopper());
        level.insert(borrowed_b, hopper());
        assert_eq!(order(&mut level, &states).len(), 2);

        let mut parts = level.lend(2, |p| Some((p.0 >> 4) as usize), None);
        let mut absorber = parts.remove(0);
        let mut absorbed = parts.remove(0);

        // Churn 50 non-borrowed block entities in each region (simulating chunks streaming in and out).
        for i in 0..50 {
            let p0 = (32 + i, 64, 0);
            states.insert(p0, 1);
            absorber.insert(p0, hopper());
            let _ = absorber.tickers(|p| states.get(&p).copied().unwrap_or(0));
            absorber.remove(&p0);

            let p1 = (128 + i, 64, 0);
            states.insert(p1, 1);
            absorbed.insert(p1, hopper());
            let _ = absorbed.tickers(|p| states.get(&p).copied().unwrap_or(0));
            absorbed.remove(&p1);
        }

        // Keep one new live block entity in `absorbed` and replace `borrowed_a` in `absorber`.
        let kept_new = (200, 64, 0);
        states.insert(kept_new, 1);
        absorbed.insert(kept_new, hopper());
        let _ = absorbed.tickers(|p| states.get(&p).copied().unwrap_or(0));

        absorber.remove(&borrowed_a);
        absorber.insert(borrowed_a, hopper());

        // Merge `absorbed` into `absorber`, then split and re-merge repeatedly.
        absorber.take_back(absorbed);
        for _ in 0..10 {
            let mut split = absorber.lend(1, |p| (p.0 >= 16).then_some(0), None);
            let mut sub = split.remove(0);
            let transient = (300, 64, 0);
            states.insert(transient, 1);
            sub.insert(transient, hopper());
            sub.remove(&transient);
            absorber.take_back(sub);
        }

        let journal_len = absorber.journal.as_ref().map_or(0, |j| j.ops.len());
        assert!(
            journal_len <= 3,
            "expected bounded journal (<= 3 active/borrowed entries), got {journal_len}"
        );

        // Landing back on the level preserves all three active block entities with live slots.
        level.take_back(absorber);
        assert!(level.lent.is_empty(), "no position stays lent");
        let mut got = order(&mut level, &states);
        got.sort();
        assert_eq!(got, vec![borrowed_a, borrowed_b, kept_new]);
    }

    /// A lend scoped to some chunks finds their block entities by chunk and lends what the whole walk would.
    #[test]
    fn a_scoped_lend_takes_the_block_entities_of_its_chunks() {
        let (mine, also, other) = ((1, 64, 1), (2, 70, 3), (17, 64, 1));
        let mut b = level();
        for pos in [mine, also, other] {
            b.insert(pos, hopper());
        }
        let region = |p: Pos| (p.0 >> 4 == 0).then_some(0);
        // The scope names chunk 0 and a chunk that holds nothing.
        let mut parts = b.lend(1, region, Some(&[(0, 0), (9, 9)]));
        assert_eq!(parts[0].len(), 2);
        assert!(parts[0].get(&mine).is_some() && parts[0].get(&also).is_some());
        assert_eq!(b.len(), 1);
        assert!(b.get(&other).is_some());
        b.take_back(parts.remove(0));
        assert_eq!(b.len(), 3);
    }

    /// A sweep of the level's ticking list, set off by another removal while a region holds block entities, keeps
    /// the lent ones' slots.
    #[test]
    fn a_sweep_keeps_the_slots_of_lent_block_entities() {
        let mut b = level();
        let (lent, other) = ((1, 64, 1), (-17, 64, 1));
        let states: HashMap<Pos, u32> = [(lent, 1), (other, 1)].into_iter().collect();
        b.insert(lent, hopper());
        b.insert(other, hopper());
        assert_eq!(order(&mut b, &states).len(), 2);
        // Only chunk 0 is lent; another block entity is removed and the list swept.
        let mut parts = b.lend(1, |p| (p.0 >> 4 == 0).then_some(0), None);
        b.remove(&other);
        let swept = b.tickers(|p| states.get(&p).copied().unwrap_or(0));
        assert_eq!(swept.iter().map(|(p, _)| *p).collect::<Vec<_>>(), [lent]);
        b.take_back(parts.remove(0));
        assert_eq!(order(&mut b, &states), [lent]);
        let slot = b.tickers(|p| states.get(&p).copied().unwrap_or(0))[0];
        assert!(b.is_live(slot));
    }

    /// Unloading a chunk removes its block entities and leaves the others'
    /// sleep alone; `retain`, which may change what it keeps, wakes them all.
    #[test]
    fn unloading_a_chunk_keeps_the_others_asleep() {
        let mut b = level();
        let (kept, gone) = ((1, 64, 1), (17, 64, 1));
        b.insert(kept, hopper());
        b.insert(gone, hopper());
        b.sleep(kept);
        b.sleep(gone);
        b.unload(|p| p.0 >> 4 == 1);
        assert!(b.get(&gone).is_none());
        assert!(!b.is_asleep(&gone));
        assert!(b.is_asleep(&kept));
        b.retain(|_, _| true);
        assert!(!b.is_asleep(&kept));
    }

    /// `remote/menus.rs` keeps the menu of a server that no clicked block holds at this position.
    #[test]
    fn a_block_entity_at_the_edge_of_the_positions_wakes_no_one() {
        let (none, asleep) = ((i32::MIN, 0, 0), (1, 64, 1));
        let mut b = level();
        b.insert(asleep, hopper());
        b.sleep(asleep);
        b.insert(none, hopper());
        assert!(b.get(&none).is_some());
        b.remove(&none);
        assert!(b.get(&none).is_none() && b.is_asleep(&asleep));
        let last = (i32::MAX, 0, 0);
        b.insert(last, BlockEntity::Mod(Box::default()));
        assert_eq!(near(&b, f64::from(i32::MAX), 0.0, 8.0), [last]);
        assert!(near(&b, 0.0, 0.0, 8.0).is_empty());
    }

    fn near(b: &BlockEntities, x: f64, z: f64, radius: f64) -> Vec<Pos> {
        let mut found: Vec<Pos> = b.mods_near(x, z, radius).copied().collect();
        found.sort();
        found
    }
    #[test]
    fn a_sleeping_block_entity_wakes_on_any_change() {
        let p = (1, 64, 1);
        let mut b = level();
        b.sleep(p);
        assert!(!b.is_asleep(&p));
        b.insert(p, hopper());
        let asleep = |b: &mut BlockEntities, wake: &dyn Fn(&mut BlockEntities)| {
            b.sleep(p);
            assert!(b.is_asleep(&p));
            wake(b);
            b.is_asleep(&p)
        };
        assert!(asleep(&mut b, &|_| {}));
        assert!(!asleep(&mut b, &|b| {
            b.get_mut(&p);
        }));
        assert!(!asleep(&mut b, &|b| {
            b.insert(p, hopper());
        }));
        assert!(!asleep(&mut b, &|b| {
            b.get_or_insert_with(p, hopper);
        }));
        assert!(!asleep(&mut b, &|b| {
            let (lease, held) = b.take(&p).unwrap();
            b.put(lease, held);
        }));
        assert!(!asleep(&mut b, &|b| b.state_changed(p, 1, 1)));
        assert!(!asleep(&mut b, &|b| b.forget(&p)));
        assert!(!asleep(&mut b, &|b| {
            b.iter_mut().count();
        }));
        assert!(!asleep(&mut b, &|b| {
            b.values_mut().count();
        }));
        assert!(!asleep(&mut b, &|b| b.retain(|_, _| true)));
        assert!(!asleep(&mut b, &|b| b.load_chunk(vec![(p, hopper())])));
        assert!(!asleep(&mut b, &|b| {
            b.remove(&p);
            b.insert(p, hopper());
        }));
        b.sleep(p);
        b.clear();
        assert!(!b.is_asleep(&p));
    }

    #[test]
    fn awake_tickers_track_sleep_and_every_wake_path() {
        let mut b = level();
        let (p0, p1, p2) = ((1, 64, 1), (2, 64, 1), (3, 64, 1));
        for pos in [p0, p1, p2] {
            b.insert(pos, hopper());
        }
        assert_eq!(
            b.awake_tickers(|_| 1)
                .iter()
                .map(|(p, _, _)| *p)
                .collect::<Vec<_>>(),
            [p0, p1, p2]
        );

        // Sleep p1: cache returns [p0, p2] in slot order and reuses the same Arc allocation.
        b.sleep(p1);
        let first = b.awake_tickers(|_| 1);
        let second = b.awake_tickers(|_| 1);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(
            first.iter().map(|(p, _, _)| *p).collect::<Vec<_>>(),
            [p0, p2]
        );

        // Unloading an unrelated chunk keeps p1 asleep; awake_tickers remains valid.
        b.insert((32, 64, 1), hopper());
        assert_eq!(
            b.awake_tickers(|_| 1)
                .iter()
                .map(|(p, _, _)| *p)
                .collect::<Vec<_>>(),
            [p0, p2, (32, 64, 1)]
        );
        b.unload(|pos| pos.0 >> 4 == 2);
        assert!(b.is_asleep(&p1));
        assert_eq!(
            b.awake_tickers(|_| 1)
                .iter()
                .map(|(p, _, _)| *p)
                .collect::<Vec<_>>(),
            [p0, p2]
        );

        // Every single wake path must bump wake_epoch, invalidate cache, and restore p1.
        let wakes: [&dyn Fn(&mut BlockEntities); 9] = [
            &|b| {
                b.get_mut(&p1);
            },
            &|b| {
                b.insert(p1, hopper());
            },
            &|b| {
                b.get_or_insert_with(p1, hopper);
            },
            &|b| {
                let (lease, held) = b.take(&p1).unwrap();
                assert!(b.put(lease, held));
            },
            &|b| {
                b.state_changed(p1, 1, 1);
            },
            &|b| {
                b.iter_mut().count();
            },
            &|b| {
                b.values_mut().count();
            },
            &|b| b.retain(|_, _| true),
            &|b| b.load_chunk(vec![(p1, hopper())]),
        ];
        for wake in wakes {
            b.sleep(p1);
            assert_eq!(
                b.awake_tickers(|_| 1)
                    .iter()
                    .map(|(p, _, _)| *p)
                    .collect::<Vec<_>>(),
                [p0, p2]
            );
            let epoch_before = b.wake_epoch();
            wake(&mut b);
            assert_ne!(b.wake_epoch(), epoch_before);
            let _ = b.awake_tickers(|_| 1);
            assert_eq!(
                b.awake_ticker_slots()
                    .iter()
                    .map(|(p, _, _)| *p)
                    .collect::<Vec<_>>(),
                [p0, p1, p2]
            );
        }

        // Remove also clears sleep state and bumps wake_epoch.
        b.sleep(p1);
        let epoch_before = b.wake_epoch();
        assert!(b.remove(&p1).is_some());
        assert_ne!(b.wake_epoch(), epoch_before);
        assert!(!b.is_asleep(&p1));
        assert_eq!(
            b.awake_tickers(|_| 1)
                .iter()
                .map(|(p, _, _)| *p)
                .collect::<Vec<_>>(),
            [p0, p2]
        );

        // Sleep p0 then clear: cache and sleep set reset cleanly.
        b.sleep(p0);
        let epoch_before = b.wake_epoch();
        b.clear();
        assert_ne!(b.wake_epoch(), epoch_before);
        assert!(b.awake_tickers(|_| 1).is_empty());
    }

    #[test]
    fn waking_post_wrap_slot_resumes_in_insertion_order() {
        let mut b = level();
        let (p0, p1, p2) = ((1, 64, 1), (2, 64, 1), (3, 64, 1));
        for pos in [p0, p1, p2] {
            b.insert(pos, hopper());
        }
        // Set next_slot right before promotion so promoted slot IDs wrap across u32::MAX -> 0 -> 1.
        b.next_slot = u32::MAX;
        let initial = b.awake_tickers(|_| 1);
        assert_eq!(initial[0].0, p0);
        assert_eq!(initial[0].1, u32::MAX);
        assert_eq!(initial[1].0, p1);
        assert_eq!(initial[1].1, 0);
        assert_eq!(initial[2].0, p2);
        assert_eq!(initial[2].1, 1);
        // Orders come from the shared `ticker_seq`, so only their relative
        // order (insertion order, never the wrapped slot ids) is pinned.
        assert!(initial[0].2 < initial[1].2 && initial[1].2 < initial[2].2);

        b.sleep(p2);
        let before_wake = b.awake_tickers(|_| 1);
        assert_eq!(
            before_wake.as_slice(),
            [(p0, u32::MAX, initial[0].2), (p1, 0, initial[1].2)]
        );
        let prev_order = before_wake[0].2;

        // Waking p2 (slot 1 < prev slot u32::MAX) must still resume after p0 via insertion order.
        let _ = b.get_mut(&p2);
        let all = b.ticker_slots();
        let idx = b.ticker_index_after(prev_order);
        assert_eq!(
            all[idx..].iter().map(|(p, _)| *p).collect::<Vec<_>>(),
            [p1, p2]
        );
    }
    #[test]
    fn a_sleeping_block_entity_wakes_when_a_block_entity_above_or_beside_changes() {
        let p = (5, 64, 5);
        let above = (5, 65, 5);
        let mut b = level();
        b.insert(p, hopper());
        let sleep = |b: &mut BlockEntities| {
            b.sleep(p);
            assert!(b.is_asleep(&p));
        };
        sleep(&mut b);
        b.insert(above, BlockEntity::Chest(vec![None; 27]));
        assert!(!b.is_asleep(&p));
        sleep(&mut b);
        b.state_changed(above, 1, 1);
        assert!(!b.is_asleep(&p));
        sleep(&mut b);
        b.wake_below(&above);
        assert!(!b.is_asleep(&p));
        // A hopper placed beside may feed it: that wakes it too.
        sleep(&mut b);
        b.insert((6, 64, 5), hopper());
        assert!(!b.is_asleep(&p));
        // One below or further away does not.
        sleep(&mut b);
        b.insert((5, 63, 5), hopper());
        b.insert((7, 64, 5), hopper());
        b.state_changed((5, 66, 5), 1, 1);
        assert!(b.is_asleep(&p));
    }
    #[test]
    fn mod_block_entities_are_listed_by_chunk_until_they_go() {
        let mut b = level();
        let modded = || BlockEntity::Mod(Box::default());
        b.insert((1, 64, 1), modded());
        b.insert((200, 64, 1), modded());
        b.insert((2, 64, 2), hopper());
        b.get_or_insert_with((3, 64, 3), modded);
        b.load_chunk(vec![((4, 64, 4), modded()), ((5, 64, 5), hopper())]);
        // Only mods, and only chunks within reach.
        assert_eq!(
            near(&b, 0.0, 0.0, 64.0),
            [(1, 64, 1), (3, 64, 3), (4, 64, 4)]
        );
        assert_eq!(near(&b, 200.0, 0.0, 8.0), [(200, 64, 1)]);
        // Taken out for a tick, still listed; removed or replaced, gone.
        let (lease, taken) = b.take(&(1, 64, 1)).unwrap();
        assert_eq!(near(&b, 0.0, 0.0, 64.0).len(), 3);
        b.put(lease, taken);
        b.remove(&(3, 64, 3));
        b.insert((4, 64, 4), hopper());
        assert_eq!(near(&b, 0.0, 0.0, 64.0), [(1, 64, 1)]);
        b.retain(|p, _| p.0 != 1);
        assert!(near(&b, 0.0, 0.0, 64.0).is_empty());
        b.clear();
        assert!(near(&b, 200.0, 0.0, 8.0).is_empty());
    }
    #[test]
    fn attachments_follow_block_entity_lifetime() {
        use horizon_mod_runtime::attachments::{AttachmentType, Holder};
        let ty = AttachmentType {
            namespace: "test",
            name: "value",
            default: || 0,
            codec: None,
            copy_on_death: false,
            sync: false,
        };
        let p = (1, 64, 2);
        let mut entities = level();
        assert!(entities.attachments_mut(p).is_none());
        entities.insert(p, hopper());
        ty.set(entities.attachments_mut(p).unwrap(), Holder::Level, 4)
            .unwrap();
        let (lease, held) = entities.take(&p).unwrap();
        entities.put(lease, held);
        assert_eq!(
            ty.get(entities.attachments_mut(p).unwrap(), Holder::Level),
            Ok(4)
        );
        entities.insert(p, hopper());
        assert_eq!(
            ty.get(entities.attachments_mut(p).unwrap(), Holder::Level),
            Ok(4)
        );
        let machine = |id: &str| {
            BlockEntity::Mod(Box::new(crate::chunk::block_entity::ModBlockEntity::new(
                id.into(),
                Default::default(),
            )))
        };
        entities.insert(p, machine("test:a"));
        assert_eq!(
            ty.get(entities.attachments_mut(p).unwrap(), Holder::Level),
            Ok(0)
        );
        ty.set(entities.attachments_mut(p).unwrap(), Holder::Level, 4)
            .unwrap();
        entities.insert(p, machine("test:a"));
        assert_eq!(
            ty.get(entities.attachments_mut(p).unwrap(), Holder::Level),
            Ok(4)
        );
        entities.insert(p, machine("test:b"));
        assert_eq!(
            ty.get(entities.attachments_mut(p).unwrap(), Holder::Level),
            Ok(0)
        );
        ty.set(entities.attachments_mut(p).unwrap(), Holder::Level, 4)
            .unwrap();
        entities.remove(&p);
        entities.insert(p, hopper());
        assert_eq!(
            ty.get(entities.attachments_mut(p).unwrap(), Holder::Level),
            Ok(0)
        );
        ty.set(entities.attachments_mut(p).unwrap(), Holder::Level, 5)
            .unwrap();
        entities.retain(|_, _| false);
        entities.insert(p, hopper());
        assert_eq!(
            ty.get(entities.attachments_mut(p).unwrap(), Holder::Level),
            Ok(0)
        );
    }

    #[test]
    fn slots_follow_vanilla_lifecycle() {
        let mut b = level();
        let mut s = HashMap::new();
        for p in [(0, 0, 0), (1, 0, 0), (2, 0, 0)] {
            s.insert(p, 1);
            b.insert(p, hopper());
        }
        assert_eq!(order(&mut b, &s), [(0, 0, 0), (1, 0, 0), (2, 0, 0)]);
        // Replacing keeps the slot; removing and placing again appends.
        let slots = b.ticker_slots();
        b.insert((0, 0, 0), hopper());
        b.remove(&(1, 0, 0));
        b.insert((1, 0, 0), hopper());
        assert_eq!(order(&mut b, &s), [(0, 0, 0), (2, 0, 0), (1, 0, 0)]);
        assert!(b.live_entity(slots[0]).is_some());
        assert!(b.live_entity(slots[1]).is_none());
        // Take and put keep it; an idle state frees it, ticking again appends.
        let (lease, e) = b.take(&(0, 0, 0)).unwrap();
        assert!(b.live_entity(slots[0]).is_none());
        b.put(lease, e);
        assert!(b.live_entity(slots[0]).is_some());
        assert_eq!(order(&mut b, &s), [(0, 0, 0), (2, 0, 0), (1, 0, 0)]);
        s.insert((2, 0, 0), 2);
        b.state_changed((2, 0, 0), 1, 2);
        assert_eq!(order(&mut b, &s), [(0, 0, 0), (1, 0, 0)]);
        s.insert((2, 0, 0), 1);
        b.state_changed((2, 0, 0), 2, 1);
        assert_eq!(order(&mut b, &s), [(0, 0, 0), (1, 0, 0), (2, 0, 0)]);
        // A slot freed during a tick is not live any more.
        let slots = b.tickers(|p| s.get(&p).copied().unwrap_or(0));
        b.retain(|p, _| *p != (1, 0, 0));
        assert!(b.is_live(slots[0]) && !b.is_live(slots[1]));
        // A block entity taken and never brought back loses its slot.
        b.take(&(0, 0, 0));
        assert_eq!(order(&mut b, &s), [(2, 0, 0)]);
        assert_eq!(order(&mut b, &s), [(2, 0, 0)]);
    }

    #[test]
    fn chunk_loads_in_open_hash_map_order() {
        // A few keys: their mixed hashes over 32 slots, read from the top.
        let positions = [
            (0, 64, 0),
            (1, 64, 0),
            (0, 64, 1),
            (15, -64, 15),
            (3, 70, 9),
        ];
        let slot = |p: &Pos| mix(java_hash(*p)) & 31;
        let mut expected = positions.to_vec();
        expected.sort_by_key(|p| std::cmp::Reverse(slot(p)));
        let distinct: std::collections::HashSet<usize> = positions.iter().map(slot).collect();
        assert_eq!(distinct.len(), positions.len());
        assert_eq!(chunk_map_order(positions), expected);
        // Past 24 keys the table doubles; every key stays, once.
        let many: Vec<Pos> = (0..100).map(|i| (i % 16, i / 16, 3)).collect();
        let order = chunk_map_order(many.iter().copied().chain(many.iter().copied()));
        assert_eq!(order.len(), 100);
    }

    /// A chunk loaded over a block entity already there: the new one replaces
    /// it, and keeps the old slot only while its block state ticks.
    #[test]
    fn loaded_chunk_replaces_block_entity_by_state() {
        let mut b = level();
        let mut s = HashMap::new();
        let (p, q) = ((0, 0, 0), (1, 0, 0));
        for pos in [p, q] {
            s.insert(pos, 1);
        }
        // Two chunks, so the order is the order they load in.
        b.load_chunk(vec![(p, hopper())]);
        b.load_chunk(vec![(q, hopper())]);
        assert_eq!(order(&mut b, &s), [p, q]);
        // Replaced where the state ticks: the slot stays in its place.
        b.load_chunk(vec![(p, hopper())]);
        assert_eq!(order(&mut b, &s), [p, q]);
        // Replaced where the state has no ticker: the slot is freed, and the
        // new block entity is the one in the map.
        s.insert(p, 2);
        b.load_chunk(vec![(p, BlockEntity::Chest(vec![None; 27]))]);
        assert_eq!(order(&mut b, &s), [q]);
        assert!(matches!(b.get(&p), Some(BlockEntity::Chest(items)) if items.len() == 27));
        // Ticking again later appends it, as any new ticker does.
        s.insert(p, 1);
        b.state_changed(p, 2, 1);
        assert_eq!(order(&mut b, &s), [q, p]);
    }

    /// A new instance (`replace`, or another type by `insert`) removes the old
    /// one: the slot stays only while the block state ticks, as
    /// `updateBlockEntityTicker` rebinds or drops the ticker. A same-type
    /// `insert` loads in place: slot and generation stay.
    #[test]
    fn replacement_keeps_its_slot_only_while_the_state_ticks() {
        let mut b = level();
        let (p, q, r, w) = ((0, 0, 0), (1, 0, 0), (2, 0, 0), (3, 0, 0));
        let mut s: HashMap<Pos, u32> = [(p, 1), (q, 1), (r, 1), (w, 1)].into();
        for pos in [p, q, r, w] {
            b.insert(pos, hopper());
        }
        assert_eq!(order(&mut b, &s), [p, q, r, w]);
        let slots = |b: &BlockEntities, pos: Pos| {
            b.ticker_slots()
                .iter()
                .find(|(p2, _)| *p2 == pos)
                .map(|&(_, slot)| slot)
        };
        // Replaced by a new instance where the state still ticks: the slot
        // stays in its place, under a new generation.
        let (slot_p, generation_p) = (slots(&b, p), b.generation(&p));
        b.replace(p, hopper());
        assert_ne!(b.generation(&p), generation_p);
        assert_eq!(order(&mut b, &s), [p, q, r, w]);
        assert_eq!(slots(&b, p), slot_p);
        // A same-type insert rewrites in place: generation and slot stay.
        let generation_q = b.generation(&q);
        b.insert(q, hopper());
        assert_eq!(b.generation(&q), generation_q);
        assert_eq!(order(&mut b, &s), [p, q, r, w]);
        // Replaced where the state has no ticker: the slot is freed.
        s.insert(r, 0);
        let generation_r = b.generation(&r);
        b.replace(r, BlockEntity::Chest(vec![None; 27]));
        assert_ne!(b.generation(&r), generation_r);
        assert_eq!(order(&mut b, &s), [p, q, w]);
        assert_eq!(slots(&b, r), None);
        // Another type by insert is a replacement too.
        s.insert(w, 0);
        b.insert(w, BlockEntity::Jukebox(Default::default()));
        assert_eq!(order(&mut b, &s), [p, q]);
        assert_eq!(slots(&b, w), None);
    }

    #[test]
    fn boxes_list_exactly_the_structure_and_test_blocks() {
        let test_block = || BlockEntity::TestInstanceBlock(Box::default());
        let listed = |b: &BlockEntities| {
            let mut v: Vec<Pos> = b.boxes().map(|(p, _)| *p).collect();
            v.sort();
            v
        };
        let mut b = level();
        let (p, q, r) = ((0, 0, 0), (1, 0, 0), (2, 0, 0));
        b.insert(p, test_block());
        b.insert(q, hopper());
        assert_eq!(listed(&b), [p]);
        // Replaced by another kind, and back.
        b.insert(p, hopper());
        assert_eq!(listed(&b), []);
        b.insert(q, test_block());
        b.get_or_insert_with(r, test_block);
        assert_eq!(listed(&b), [q, r]);
        // Taken out: not shown until put back; replacement during take wins.
        let (lease, taken) = b.take(&q).unwrap();
        assert_eq!(listed(&b), [r]);
        b.put(lease, taken);
        assert_eq!(listed(&b), [q, r]);
        let (lease, taken) = b.take(&r).unwrap();
        b.insert(r, hopper());
        assert!(!b.put(lease, taken));
        assert_eq!(listed(&b), [q]);
        b.remove(&q);
        assert_eq!(listed(&b), []);
        b.load_chunk(vec![(p, test_block()), (q, hopper())]);
        assert_eq!(listed(&b), [p]);
        b.retain(|pos, _| *pos != p);
        assert_eq!(listed(&b), []);
        b.insert(r, test_block());
        b.clear();
        assert!(b.boxes.is_empty());
    }

    /// On an aliased level a transaction may journal a block entity at any alias: its ticker is
    /// read there, and it is put back at its stored position, where every alias finds it.
    #[test]
    fn a_block_entity_restored_at_an_alias_is_back_at_its_stored_position() {
        let mut b = level();
        // X repeats every four chunks, 64 blocks.
        b.set_alias(crate::chunk_map::tests::repeat_x(4));
        let (stored, alias) = ((3, 70, 4), (67, 70, 4));
        b.insert(stored, hopper());
        assert_eq!(
            b.ticker_registration(&alias),
            b.ticker_registration(&stored)
        );
        assert_eq!(b.revision(&alias), b.revision(&stored));
        let ticker = b.ticker_registration(&alias);
        let generation = b.generation(&alias).expect("generation");
        let entity = b.remove(&alias).expect("removed");
        assert!(b.get(&stored).is_none());
        b.restore_removed(alias, entity, generation, ticker);
        for at in [stored, alias, (-61, 70, 4)] {
            assert!(b.get(&at).is_some(), "{at:?}");
            assert_eq!(b.generation(&at), Some(generation));
        }
        assert!(b.map.get(&stored).is_some(), "kept at the stored key");
    }

    #[test]
    fn unloading_chunks_by_the_index_is_unloading_by_a_scan() {
        let campfire = || BlockEntity::Campfire(Box::default());
        let fill = |b: &mut BlockEntities| {
            for x in [-20, -3, 0, 5, 17, 33] {
                for z in [-17, 0, 9, 40] {
                    let entity = if (x + z) % 2 == 0 {
                        hopper()
                    } else {
                        campfire()
                    };
                    b.insert((x, 64, z), entity);
                }
            }
            b.insert((15, -80, 15), hopper());
            b.insert((15, 400, 15), campfire());
            b.insert((16, 400, 15), campfire());
            b.sleep((5, 64, 9));
            b.sleep((17, 64, -17));
            b.take(&(0, 64, 0)).unwrap()
        };
        let (mut a, mut b) = (level(), level());
        let (_lease_a, _) = fill(&mut a);
        let (_lease_b, _) = fill(&mut b);
        let chunks = [(0, 0), (2, 2), (-2, -2)];
        a.unload(|p| chunks.contains(&chunk_of(*p)));
        b.unload_chunks(&chunks);
        let keys = |b: &BlockEntities| {
            let mut v: Vec<Pos> = b.keys().copied().collect();
            v.sort();
            v
        };
        assert_eq!(keys(&a), keys(&b));
        assert!(!b.contains_key(&(15, -80, 15)));
        assert!(!b.contains_key(&(15, 400, 15)));
        assert!(b.contains_key(&(16, 400, 15)));
        for p in keys(&a) {
            assert_eq!(a.is_asleep(&p), b.is_asleep(&p), "{p:?}");
        }
        assert!(b.is_asleep(&(17, 64, -17)));
        let listed_camps = |b: &BlockEntities| {
            let mut v: Vec<Pos> = b.listed(Listed::Campfire).map(|(p, _)| *p).collect();
            v.sort();
            v
        };
        assert_eq!(listed_camps(&a), listed_camps(&b));
        let mut indexed: Vec<Pos> = b.by_chunk.values().flatten().copied().collect();
        indexed.sort();
        assert_eq!(indexed, keys(&b));
        assert!(b.by_chunk.values().all(|set| !set.is_empty()));
    }

    #[test]
    fn only_brushables_that_may_show_an_item_are_listed() {
        use crate::chunk::block_entity::Brushable;
        use crate::items::ItemStack;
        let idle = || BlockEntity::Brushable(Box::default());
        let shown = || {
            BlockEntity::Brushable(Box::new(Brushable {
                item: Some(ItemStack::new("minecraft:diamond", 1)),
                hit_direction: Some(1),
                ..Default::default()
            }))
        };
        let listed = |b: &BlockEntities| {
            let mut v: Vec<Pos> = b.listed(Listed::Brushable).map(|(p, _)| *p).collect();
            v.sort();
            v
        };
        let (p, q, r) = ((0, 0, 0), (1, 0, 0), (2, 0, 0));
        let mut b = level();
        b.load_chunk(vec![(p, idle()), (q, shown()), (r, idle())]);
        assert_eq!(listed(&b), [q]);
        // Brushing writes the item and the face through `get_mut`.
        if let Some(BlockEntity::Brushable(brushed)) = b.get_mut(&p) {
            brushed.item = Some(ItemStack::new("minecraft:diamond", 1));
            brushed.hit_direction = Some(1);
        }
        assert_eq!(listed(&b), [p, q]);
        // One lent out and left alone goes again; the brushed ones stay.
        assert!(b.get_mut(&r).is_some());
        assert_eq!(listed(&b), [p, q, r]);
        b.settle_brushables();
        assert_eq!(listed(&b), [p, q]);
        // A server's update replaces the whole block entity.
        b.insert(q, idle());
        b.insert(r, shown());
        assert_eq!(listed(&b), [p, r]);
        b.remove(&p);
        assert_eq!(listed(&b), [r]);
        for change in [
            (|b: &mut BlockEntities| b.iter_mut().for_each(drop)) as fn(&mut BlockEntities),
            |b| b.values_mut().for_each(drop),
            |b| b.retain(|_, _| true),
        ] {
            b.insert(q, idle());
            assert_eq!(listed(&b), [r]);
            change(&mut b);
            assert_eq!(listed(&b), [q, r]);
            b.settle_brushables();
            assert_eq!(listed(&b), [r]);
        }
    }

    #[test]
    fn each_listed_kind_lists_exactly_its_block_entities() {
        let campfire = || BlockEntity::Campfire(Box::default());
        let shelf = || BlockEntity::Shelf(Box::default());
        let listed = |b: &BlockEntities, kind: Listed| {
            let mut v: Vec<Pos> = b.listed(kind).map(|(p, _)| *p).collect();
            v.sort();
            v
        };
        let mut b = level();
        let (p, q, r) = ((0, 0, 0), (1, 0, 0), (2, 0, 0));
        b.insert(p, campfire());
        b.insert(q, hopper());
        assert_eq!(listed(&b, Listed::Campfire), [p]);
        assert_eq!(listed(&b, Listed::Shelf), []);
        b.insert(p, shelf());
        assert_eq!(listed(&b, Listed::Campfire), []);
        assert_eq!(listed(&b, Listed::Shelf), [p]);
        b.insert(q, campfire());
        b.get_or_insert_with(r, campfire);
        assert_eq!(listed(&b, Listed::Campfire), [q, r]);
        let (lease, taken) = b.take(&q).unwrap();
        assert_eq!(listed(&b, Listed::Campfire), [r]);
        b.put(lease, taken);
        assert_eq!(listed(&b, Listed::Campfire), [q, r]);
        let (lease, taken) = b.take(&r).unwrap();
        b.insert(r, hopper());
        assert!(!b.put(lease, taken));
        assert_eq!(listed(&b, Listed::Campfire), [q]);
        b.remove(&q);
        assert_eq!(listed(&b, Listed::Campfire), []);
        b.load_chunk(vec![(q, campfire()), (r, shelf())]);
        assert_eq!(listed(&b, Listed::Campfire), [q]);
        assert_eq!(listed(&b, Listed::Shelf), [p, r]);
        b.retain(|pos, _| *pos != r);
        assert_eq!(listed(&b, Listed::Shelf), [p]);
        let scanned = |b: &BlockEntities| {
            let mut v: Vec<Pos> = b
                .iter()
                .filter(|(_, e)| matches!(e, BlockEntity::Campfire(_) | BlockEntity::Shelf(_)))
                .map(|(p, _)| *p)
                .collect();
            v.sort();
            v
        };
        let mut both = [listed(&b, Listed::Campfire), listed(&b, Listed::Shelf)].concat();
        both.sort();
        assert_eq!(both, scanned(&b));
        b.clear();
        assert!(b.listed.iter().all(FxHashSet::is_empty));
    }

    #[test]
    fn an_end_gateway_is_listed_exactly_while_its_block_entity_is_stored() {
        let listed = |b: &BlockEntities| {
            let mut v: Vec<Pos> = b.listed(Listed::EndGateway).map(|(p, _)| *p).collect();
            v.sort();
            v
        };
        let mut b = level();
        let p = (4, 64, -9);
        let gateway = || BlockEntity::for_block("minecraft:end_gateway").expect("a gateway");
        b.insert(p, gateway());
        assert_eq!(listed(&b), [p]);
        let (lease, taken) = b.take(&p).unwrap();
        assert_eq!(listed(&b), []);
        b.put(lease, taken);
        assert_eq!(listed(&b), [p]);
        b.insert(p, hopper());
        assert_eq!(listed(&b), []);
        b.remove(&p);
        assert_eq!(listed(&b), []);
        b.load_chunk(vec![(p, gateway())]);
        assert_eq!(listed(&b), [p]);
        b.replace(p, BlockEntity::for_block("minecraft:end_gateway").unwrap());
        assert_eq!(listed(&b), [p]);
        b.retain(|pos, _| *pos != p);
        assert_eq!(listed(&b), []);
    }

    const HOPPERS: i32 = 8000;
    const SAMPLE_CHUNKS: [(i32, i32); 5] = [(0, 0), (16, 0), (32, 0), (48, 0), (64, 0)];

    fn many_block_entities() -> BlockEntities {
        let mut b = level();
        for i in 0..HOPPERS {
            let x = (i % 200) * 16;
            let z = (i / 200) * 16;
            b.insert((x, 64, z), hopper());
        }
        for i in 0..8 {
            b.insert((i, 70, 1), BlockEntity::Beacon(Box::default()));
            b.insert((i, 71, 2), BlockEntity::Campfire(Box::default()));
        }
        b
    }

    #[test]
    fn the_indexes_match_a_full_scan() {
        let mut scanned = many_block_entities();
        let mut indexed = many_block_entities();
        let mut beacons: Vec<_> = scanned
            .iter()
            .filter_map(|(p, e)| matches!(e, BlockEntity::Beacon(_)).then_some(*p))
            .collect();
        let mut listed: Vec<_> = indexed.listed(Listed::Beacon).map(|(p, _)| *p).collect();
        beacons.sort_unstable();
        listed.sort_unstable();
        assert_eq!(beacons.len(), 8);
        assert_eq!(beacons, listed);

        scanned.unload(|p| SAMPLE_CHUNKS.contains(&chunk_of(*p)));
        indexed.unload_chunks(&SAMPLE_CHUNKS);
        let keys = |ents: &BlockEntities| {
            let mut positions: Vec<_> = ents.keys().copied().collect();
            positions.sort_unstable();
            positions
        };
        assert_eq!(keys(&scanned), keys(&indexed));
    }

    /// Same machine, one process. The scan walks every block entity; the index walks the kind or chunk.
    #[test]
    fn measure_block_entity_indexes_against_a_full_scan() {
        use std::time::Instant;
        if !std::env::var("HORIZON_MEASURE_BLOCK_ENTITIES").is_ok_and(|value| value == "1") {
            return;
        }
        const RUNS: usize = 11;
        let b = many_block_entities();
        let time_scan = || {
            let start = Instant::now();
            let n = b
                .iter()
                .filter(|(_, e)| matches!(e, BlockEntity::Beacon(_)))
                .count();
            (start.elapsed().as_nanos(), n)
        };
        let time_index = || {
            let start = Instant::now();
            let n = b.listed(Listed::Beacon).count();
            (start.elapsed().as_nanos(), n)
        };
        for _ in 0..2 {
            let _ = time_scan();
            let _ = time_index();
        }
        let mut scan = Vec::with_capacity(RUNS);
        let mut index = Vec::with_capacity(RUNS);
        for _ in 0..RUNS {
            let (dt, n) = time_scan();
            assert_eq!(n, 8);
            scan.push(dt);
            let (dt, n) = time_index();
            assert_eq!(n, 8);
            index.push(dt);
        }
        let (scan_m, scan_p, scan_w) = spread(&mut scan);
        let (index_m, index_p, index_w) = spread(&mut index);
        let mut unload_scan = Vec::new();
        let mut unload_index = Vec::new();
        for _ in 0..2 {
            let mut warm = many_block_entities();
            warm.unload(|p| SAMPLE_CHUNKS.contains(&chunk_of(*p)));
            let mut warm = many_block_entities();
            warm.unload_chunks(&SAMPLE_CHUNKS);
        }
        for _ in 0..RUNS {
            let mut left = many_block_entities();
            let start = Instant::now();
            left.unload(|p| SAMPLE_CHUNKS.contains(&chunk_of(*p)));
            unload_scan.push(start.elapsed().as_nanos());
            let mut right = many_block_entities();
            let start = Instant::now();
            right.unload_chunks(&SAMPLE_CHUNKS);
            unload_index.push(start.elapsed().as_nanos());
        }
        let (us_m, us_p, us_w) = spread(&mut unload_scan);
        let (ui_m, ui_p, ui_w) = spread(&mut unload_index);
        let report = format!(
            "scene hoppers={HOPPERS} beacons=8 campfires=8 runs={RUNS}\n             kind_scan_ns median={scan_m} p95={scan_p} worst={scan_w}\n             kind_index_ns median={index_m} p95={index_p} worst={index_w}\n             unload_scan_ns median={us_m} p95={us_p} worst={us_w}\n             unload_index_ns median={ui_m} p95={ui_p} worst={ui_w}\n"
        );
        let path = std::env::temp_dir().join("hz-measure-blocks.txt");
        std::fs::write(&path, &report).unwrap();
        println!("{report}");
    }

    fn spread(samples: &mut [u128]) -> (u128, u128, u128) {
        samples.sort_unstable();
        let n = samples.len();
        let median = samples[n / 2];
        let p95_at = ((n as f64) * 0.95).ceil() as usize - 1;
        (median, samples[p95_at], samples[n - 1])
    }

    /// Marker drawing and `boxes` name the same test instance blocks, and the box list is
    /// faster than walking every block entity. Scene: 8000 chests and 3 test blocks.
    #[test]
    fn test_instance_markers_come_from_the_box_list() {
        use std::time::Instant;
        const CHESTS: i32 = 8000;
        const RUNS: usize = 11;
        let mut entities = level();
        for i in 0..CHESTS {
            entities.insert(((i % 200) * 16, 64, (i / 200) * 16), hopper());
        }
        let tests = [(1, 70, 1), (40, 70, 2), (90, 80, 3)];
        for pos in tests {
            entities.insert(pos, BlockEntity::TestInstanceBlock(Box::default()));
        }
        let from_scan = |entities: &BlockEntities| {
            let mut v: Vec<_> = entities
                .iter()
                .filter_map(|(pos, entity)| {
                    matches!(entity, BlockEntity::TestInstanceBlock(_)).then_some(*pos)
                })
                .collect();
            v.sort();
            v
        };
        let from_boxes = |entities: &BlockEntities| {
            let mut v: Vec<_> = entities
                .boxes()
                .filter_map(|(pos, entity)| {
                    matches!(entity, BlockEntity::TestInstanceBlock(_)).then_some(*pos)
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(from_scan(&entities), tests.to_vec());
        assert_eq!(from_boxes(&entities), from_scan(&entities));
        let mut scans = Vec::new();
        let mut boxes = Vec::new();
        for _ in 0..2 {
            let _ = from_scan(&entities);
            let _ = from_boxes(&entities);
        }
        for _ in 0..RUNS {
            let start = Instant::now();
            assert_eq!(from_scan(&entities).len(), 3);
            scans.push(start.elapsed().as_nanos());
            let start = Instant::now();
            assert_eq!(from_boxes(&entities).len(), 3);
            boxes.push(start.elapsed().as_nanos());
        }
        scans.sort_unstable();
        boxes.sort_unstable();
        let med = |s: &[u128]| s[s.len() / 2];
        let p95 = |s: &[u128]| s[((s.len() as f64) * 0.95).ceil() as usize - 1];
        let report = format!(
            "scene chests={CHESTS} test_instances=3 runs={RUNS}\n\
             scan_ns median={} p95={} worst={}\n\
             boxes_ns median={} p95={} worst={}\n",
            med(&scans),
            p95(&scans),
            scans[scans.len() - 1],
            med(&boxes),
            p95(&boxes),
            boxes[boxes.len() - 1],
        );
        std::fs::write(std::env::temp_dir().join("hz-measure-markers.txt"), &report).unwrap();
        println!("{report}");
        // Pin the work avoided, not host scheduling: wall-clock samples remain diagnostics.
        assert_eq!(entities.iter().count(), CHESTS as usize + tests.len());
        assert_eq!(entities.boxes().count(), tests.len());
    }
}

#[cfg(test)]
#[path = "block_entities/on_load_tests.rs"]
mod on_load_tests;
