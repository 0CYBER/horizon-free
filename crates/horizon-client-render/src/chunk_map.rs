//! Resident chunk membership, with a token for consumers that cache its keys.
use crate::{
    chunk::Chunk,
    fast_hash::{FxHashMap, FxHashSet},
};
use std::{
    collections::{
        VecDeque,
        hash_map::{Entry, Iter, ValuesMut},
    },
    ops::Deref,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use horizon_core::chunk_alias::LevelAlias;
use horizon_mod_runtime::attachments::{
    ATTACHMENTS_KEY, AttachmentError, Attachments, Holder, attachment_compound,
    observer::AttachmentObserver,
};

type Key = (i32, i32);
type Columns = FxHashMap<Key, Arc<Chunk>>;
static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);
fn next_revision() -> u64 {
    NEXT_REVISION.fetch_add(1, Ordering::Relaxed)
}

/// The membership changes one map keeps for the consumers that read them
/// every tick (`TickChunkMembership.synchronize`); older ones are dropped.
const MAX_RECENT_DELTAS: usize = 256;

/// One membership change of one `ChunkMap`, stamped with the revision it
/// brought the map to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChunkMembershipDelta {
    /// A column newly loaded or generated into this map (`ChunkMap::insert`).
    Added(Key),
    /// A live column returned from a region transfer (`ChunkMap::take_back`).
    Returned(Key),
    Removed(Key),
    Reset,
}

/// Direct-mapped toroidal lookup entry for resident chunk columns.
#[derive(Clone)]
struct CachedSlot {
    key_packed: u64,
    chunk: Option<Arc<Chunk>>,
}
impl CachedSlot {
    const EMPTY: Self = Self {
        key_packed: 0,
        chunk: None,
    };
}

#[inline(always)]
fn pack_key(cx: i32, cz: i32) -> u64 {
    u64::from(cx as u32) | (u64::from(cz as u32) << 32)
}

#[inline(always)]
fn grid_index(cx: i32, cz: i32, mask: i32, shift: u8) -> usize {
    (((cz & mask) as usize) << shift) | ((cx & mask) as usize)
}

#[inline]
fn evict_grid_slot(grid: &mut [CachedSlot], mask: i32, shift: u8, missing: &mut usize, key: Key) {
    if mask != 0 {
        let idx = grid_index(key.0, key.1, mask, shift);
        let slot = &mut grid[idx];
        if slot.chunk.is_some() && slot.key_packed == pack_key(key.0, key.1) {
            slot.chunk = None;
            *missing += 1;
        }
    }
}

fn touch_fields(touched: &mut VecDeque<Key>, touched_base: &mut u64, key: Key) {
    if touched.len() >= MAX_TOUCHED {
        touched.pop_front();
        *touched_base += 1;
    }
    touched.push_back(key);
}

/// Read access behaves like a map. Structural writes are explicit so edits to
/// blocks or light don't invalidate consumers of the loaded chunk key set.
/// Tokens are process-wide: replacing the entire map also invalidates caches.
pub struct ChunkMap {
    /// Toroidal power-of-two direct-mapped cache (`(cz & mask) << shift | (cx & mask)`)
    /// for O(1) hash-free `get`, `get_chunk` and `contains_key` lookups.
    /// Entries are cleared before mutable chunk access so `Arc::make_mut` sees
    /// unique ownership and avoids copy-on-write cloning.
    grid: Box<[CachedSlot]>,
    grid_mask: i32,
    grid_shift: u8,
    /// Exact count of resident chunks in `columns` not currently stored in
    /// `grid` (due to toroidal collisions or unrefreshed `get_mut`/`values_mut`/
    /// `attachments_mut` evictions). When 0, every resident chunk sits in its
    /// `grid` slot, letting unloaded-chunk queries return without hashing into
    /// `columns`.
    grid_missing: usize,
    columns: Columns,
    revision: u64,
    /// Changes when a resident column disappears or is replaced without block writes.
    pub(crate) resident_revision: u64,
    /// The oldest revision `recent_deltas` still answers for: the revision of
    /// the change it last dropped, or the revision that cleared them. A
    /// consumer holding an older one rebuilds, it does not replay.
    min_valid_revision: u64,
    /// This map's recent membership changes, in revision order.
    /// Revisions are process-wide: the numbers missing in between belong to
    /// the other maps (a server thread's, another dimension's), which say
    /// nothing about this one's keys.
    recent_deltas: VecDeque<(u64, ChunkMembershipDelta)>,
    /// The resident chunks generation has not placed its animals in yet.
    fresh: FxHashSet<Key>,
    /// Resident columns that entered this map via live region transfer (`lend` / `take_back`)
    /// rather than a fresh `insert`, so full-scan consumers still distinguish them from disk loads.
    transferred: FxHashSet<Key>,
    /// The columns inserted (loaded, or put in place of the resident one) since the anticheat's
    /// recorder last took them, with their `world::recorder_order`, at most
    /// `RECORDER_WRITES_KEPT`; kept only while it runs: their blocks changed without a write in
    /// `World::recorder_writes`.
    pub recorder_loads: Option<Vec<(Key, u64)>>,
    attachment_observer: Option<Arc<dyn AttachmentObserver>>,
    /// For each column, how many of the 3×3 columns around it (itself
    /// included) are resident; absent when none is. `surrounded` asks one
    /// map instead of nine every tick, for every ticking chunk.
    near: FxHashMap<Key, u8>,
    /// Which map this is, for the consumers of `touched_since` (a replaced or swapped map).
    identity: u64,
    /// The columns a writer was handed, inserted or removed, in order: a consumer that keeps a
    /// per-column answer re-reads only these (`touched_since`).
    touched: VecDeque<Key>,
    /// The sequence number of `touched[0]`.
    touched_base: u64,
    /// The sequence number from which every column may have changed (`values_mut`, `clear`).
    touched_all: u64,
    /// The level's chunk alias (`horizon_core::chunk_alias`): a key names the stored column
    /// `alias.chunk(key)`, so code walking `cx ± 1` crosses into an aliased column unknowingly.
    alias: LevelAlias,
}
/// The columns `ChunkMap::touched_since` remembers; an older cursor rebuilds.
const MAX_TOUCHED: usize = 8192;
impl Default for ChunkMap {
    fn default() -> Self {
        let revision = next_revision();
        Self {
            grid: Box::new([]),
            grid_mask: 0,
            grid_shift: 0,
            grid_missing: 0,
            columns: Columns::default(),
            revision,
            resident_revision: revision,
            min_valid_revision: revision,
            recent_deltas: VecDeque::new(),
            fresh: FxHashSet::default(),
            transferred: FxHashSet::default(),
            recorder_loads: None,
            attachment_observer: None,
            near: FxHashMap::default(),
            identity: next_revision(),
            touched: VecDeque::new(),
            touched_base: 0,
            touched_all: 0,
            alias: LevelAlias::default(),
        }
    }
}
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ChunkMap>();
};
// Only residency installation binds saved maps. Lighting COW leaves these shared
// entries indexed; attachment access below rebinds an extras COW before its write.
fn bind_saved_attachments(
    observer: &dyn AttachmentObserver,
    key: Key,
    chunk: &mut Arc<Chunk>,
) -> bool {
    let Some(saved) = &chunk.saved else {
        return false;
    };
    if !saved.attachments.has_index_entries() && !saved.attachments.has_index_binding() {
        return false;
    }
    let saved = Arc::make_mut(Arc::make_mut(chunk).saved.as_mut().unwrap());
    observer
        .bind(Holder::Chunk([key.0, key.1]), &mut saved.attachments)
        .is_some()
}

impl Drop for ChunkMap {
    fn drop(&mut self) {
        self.unload_attachments();
    }
}

impl ChunkMap {
    /// Give this map its level's chunk alias. Set it on an empty map, before any column arrives.
    pub fn set_alias(&mut self, alias: LevelAlias) {
        debug_assert!(self.columns.is_empty(), "the alias of a map in use changed");
        self.alias = alias;
    }
    /// The level's chunk alias.
    #[inline(always)]
    pub fn alias(&self) -> &LevelAlias {
        &self.alias
    }
    /// The stored column a key names: itself, without an alias.
    #[inline(always)]
    pub fn canonical(&self, key: Key) -> Key {
        self.alias.chunk(key.0, key.1)
    }
    /// Install the authoritative dimension's observer, including already loaded
    /// saved entries before their first read. Client/worker maps have no observer.
    pub fn observe_attachments(&mut self, observer: Arc<dyn AttachmentObserver>) {
        self.unload_attachments();
        if self.grid_mask != 0 {
            self.invalidate_grid();
        }
        for (key, chunk) in &mut self.columns {
            bind_saved_attachments(&*observer, *key, chunk);
        }
        if self.grid_mask != 0 {
            self.rebuild_grid(self.grid_shift);
        }
        self.attachment_observer = Some(observer);
    }

    fn unload_attachments(&self) {
        if let Some(observer) = &self.attachment_observer {
            for key in self.columns.keys() {
                observer.unload(Holder::Chunk([key.0, key.1]));
            }
        }
    }

    #[inline(always)]
    fn grid_idx(&self, cx: i32, cz: i32) -> usize {
        grid_index(cx, cz, self.grid_mask, self.grid_shift)
    }

    fn rebuild_grid(&mut self, shift: u8) {
        let side = 1usize << shift;
        let len = side * side;
        if self.grid.len() != len {
            self.grid = vec![CachedSlot::EMPTY; len].into_boxed_slice();
        } else {
            self.grid.fill(CachedSlot::EMPTY);
        }
        self.grid_shift = shift;
        self.grid_mask = (side - 1) as i32;
        let mut missing = 0usize;
        for (&(cx, cz), chunk) in &self.columns {
            let idx = grid_index(cx, cz, self.grid_mask, self.grid_shift);
            if self.grid[idx].chunk.is_some() {
                missing += 1;
            }
            self.grid[idx] = CachedSlot {
                key_packed: pack_key(cx, cz),
                chunk: Some(Arc::clone(chunk)),
            };
        }
        self.grid_missing = missing;
    }

    fn invalidate_grid(&mut self) {
        if self.grid_mask != 0 {
            self.grid.fill(CachedSlot::EMPTY);
            self.grid_missing = self.columns.len();
        }
    }

    /// Whether every resident chunk in `columns` currently sits in its toroidal
    /// `grid` slot, allowing unloaded-chunk lookups to return without hashing.
    #[inline(always)]
    pub fn grid_complete(&self) -> bool {
        self.grid_missing == 0
    }

    /// Reference to the resident `Arc<Chunk>` at `key`, served from the O(1)
    /// toroidal grid without hashing on the hot path.
    #[inline(always)]
    pub fn get(&self, key: &Key) -> Option<&Arc<Chunk>> {
        let mask = self.grid_mask;
        if mask == 0 {
            debug_assert!(self.columns.is_empty());
            return None;
        }
        let key = &self.canonical(*key);
        let (cx, cz) = *key;
        let idx = grid_index(cx, cz, mask, self.grid_shift);
        if let Some(slot) = self.grid.get(idx) {
            if let Some(chunk) = &slot.chunk
                && slot.key_packed == pack_key(cx, cz)
            {
                return Some(chunk);
            }
            if self.grid_missing == 0 {
                return None;
            }
        }
        self.columns.get(key)
    }

    /// Direct reference to the resident `Chunk` at `(cx, cz)`, served from the
    /// O(1) toroidal grid without hashing on the hot path.
    #[inline(always)]
    pub fn get_chunk(&self, cx: i32, cz: i32) -> Option<&Chunk> {
        self.get(&(cx, cz)).map(|c| &**c)
    }

    /// Whether chunk `key` is resident, served from the O(1) toroidal grid on the
    /// hot path before falling back to `columns`.
    #[inline(always)]
    pub fn contains_key(&self, key: &Key) -> bool {
        self.get(key).is_some()
    }

    /// Mutates a resident chunk in place while keeping its toroidal grid slot
    /// refreshed (drops the grid's `Arc` before `f` so `Arc::make_mut` avoids
    /// copy-on-write cloning, then restores or opportunistically populates the
    /// slot afterward without breaking `grid_complete()`).
    #[inline]
    pub fn mutate_chunk<R>(&mut self, key: Key, f: impl FnOnce(&mut Arc<Chunk>) -> R) -> Option<R> {
        self.mutate_chunk_with(key, true, f)
    }

    /// [`Self::mutate_chunk`] for a change of how a column is stored, never of what it holds
    /// (`terrain_tiers`' packing and unpacking): the consumers that keep what they read
    /// (`touched_since`) are not told, as nothing they read changed.
    #[inline]
    pub fn mutate_storage<R>(
        &mut self,
        key: Key,
        f: impl FnOnce(&mut Arc<Chunk>) -> R,
    ) -> Option<R> {
        self.mutate_chunk_with(key, false, f)
    }

    #[inline]
    fn mutate_chunk_with<R>(
        &mut self,
        key: Key,
        touch: bool,
        f: impl FnOnce(&mut Arc<Chunk>) -> R,
    ) -> Option<R> {
        let key = self.canonical(key);
        let chunk = self.columns.get_mut(&key)?;
        if touch {
            touch_fields(&mut self.touched, &mut self.touched_base, key);
        }
        evict_grid_slot(
            &mut self.grid,
            self.grid_mask,
            self.grid_shift,
            &mut self.grid_missing,
            key,
        );
        let out = f(chunk);
        if self.grid_mask != 0 {
            let idx = grid_index(key.0, key.1, self.grid_mask, self.grid_shift);
            let slot = &mut self.grid[idx];
            if slot.chunk.is_none() {
                *slot = CachedSlot {
                    key_packed: pack_key(key.0, key.1),
                    chunk: Some(Arc::clone(chunk)),
                };
                self.grid_missing -= 1;
            }
        }
        Some(out)
    }

    /// The live map, rebound after extras COW but never merely for lighting COW.
    pub fn attachments_mut(&mut self, key: &Key) -> Result<&mut Attachments, AttachmentError> {
        let key = &self.canonical(*key);
        let chunk = self
            .columns
            .get_mut(key)
            .ok_or(AttachmentError::MissingHolder)?;
        evict_grid_slot(
            &mut self.grid,
            self.grid_mask,
            self.grid_shift,
            &mut self.grid_missing,
            *key,
        );
        let saved = Arc::make_mut(Arc::make_mut(chunk).saved.get_or_insert_default());
        attachment_compound(saved.root.get(&ATTACHMENTS_KEY.into()))?;
        if let Some(observer) = &self.attachment_observer
            && !saved.attachments.has_index_binding()
        {
            let _ = observer.bind(Holder::Chunk([key.0, key.1]), &mut saved.attachments);
        }
        Ok(&mut saved.attachments)
    }

    #[inline]
    pub fn membership_revision(&self) -> u64 {
        self.revision
    }
    /// The map's identity and the sequence number the next touch takes: a consumer that
    /// has read every column now keeps them for `touched_since`.
    pub fn touch_cursor(&self) -> (u64, u64) {
        (self.identity, self.touched_base + self.touched.len() as u64)
    }
    /// The columns touched (handed out mutably, inserted, removed) since `cursor`, a
    /// `touch_cursor` of this map; `None` when everything may have changed since (another
    /// map, `values_mut`, `clear`, or a cursor older than what is kept): read it all again.
    /// A column not listed is the one the consumer read last.
    pub fn touched_since(&self, cursor: (u64, u64)) -> Option<impl Iterator<Item = &Key> + '_> {
        let (identity, seq) = cursor;
        if identity != self.identity || seq < self.touched_all || seq < self.touched_base {
            return None;
        }
        Some(self.touched.iter().skip((seq - self.touched_base) as usize))
    }
    fn touch(&mut self, key: Key) {
        touch_fields(&mut self.touched, &mut self.touched_base, key);
    }
    fn touch_all(&mut self) {
        // One more than the entries dropped: the cursor moves even for a consumer that had
        // read every entry (its sequence number is then the old end of the log).
        self.touched_base += self.touched.len() as u64 + 1;
        self.touched.clear();
        self.touched_all = self.touched_base;
    }
    fn record_delta(&mut self, delta: ChunkMembershipDelta) {
        if self.recent_deltas.len() >= MAX_RECENT_DELTAS
            && let Some((evicted, _)) = self.recent_deltas.pop_front()
        {
            self.min_valid_revision = evicted;
        }
        self.recent_deltas.push_back((self.revision, delta));
    }
    /// This map's membership changes since `last_revision`, one of its own
    /// earlier `membership_revision`s, or `None` when they can no longer be
    /// answered: the consumer's revision predates what the ring kept, the map
    /// was cleared since (a reset rebuilds everything), or the revision is not
    /// this map's, which its own revisions give away: every one of them in the
    /// answered range is the opening revision or a change the ring still
    /// holds, so a revision another map took in between is refused, not
    /// replayed.
    pub fn deltas_since(
        &self,
        last_revision: u64,
    ) -> Option<impl Iterator<Item = (u64, ChunkMembershipDelta)> + '_> {
        if last_revision == 0
            || last_revision < self.min_valid_revision
            || last_revision > self.revision
            || self.recent_deltas.is_empty()
        {
            return None;
        }
        let pos = self
            .recent_deltas
            .partition_point(|(rev, _)| *rev <= last_revision);
        // A revision this map never took: another map's, drawing on the same
        // process-wide counter. Only the opening revision and the ones the
        // ring still holds are this map's.
        let is_own_revision = last_revision == self.min_valid_revision
            || (pos > 0 && self.recent_deltas[pos - 1].0 == last_revision);
        if !is_own_revision {
            return None;
        }
        let slice = self.recent_deltas.range(pos..);
        if slice
            .clone()
            .any(|(_, d)| *d == ChunkMembershipDelta::Reset)
        {
            return None;
        }
        Some(slice.copied())
    }
    /// Put `chunk` at `key`, its stored column ([`Self::canonical`]): a chunk is stored once,
    /// and every alias finds it there.
    pub fn insert(&mut self, key: Key, mut chunk: Arc<Chunk>) -> Option<Arc<Chunk>> {
        debug_assert_eq!(
            key,
            self.canonical(key),
            "an aliased map was handed an alias, not its stored key"
        );
        let key = self.canonical(key);
        self.touch(key);
        // Collecting the limits scans every block-entity source; when the chunk already
        // has none and no source carries a valid one, the result is the empty map it has.
        let limits = match &chunk.saved {
            Some(saved)
                if !chunk.container_stack_limits.is_empty()
                    || saved.block_entity_sources.iter().any(|(_, tag)| {
                        matches!(tag.get("horizon:stack_limit"), Some(horizon_core::nbt::Tag::Int(n)) if (1..=99).contains(n))
                    }) =>
            {
                saved
                    .block_entity_sources
                    .iter()
                    .filter_map(|(pos, tag)| match tag.get("horizon:stack_limit") {
                        Some(horizon_core::nbt::Tag::Int(n)) if (1..=99).contains(n) => {
                            Some((*pos, *n as u32))
                        }
                        _ => None,
                    })
                    .collect()
            }
            _ => Default::default(),
        };
        if chunk.container_stack_limits != limits {
            Arc::make_mut(&mut chunk).container_stack_limits = limits;
        }
        if let Some(observer) = &self.attachment_observer {
            let bound = bind_saved_attachments(&**observer, key, &mut chunk);
            if !bound && self.columns.contains_key(&key) {
                observer.unload(Holder::Chunk([key.0, key.1]));
            }
        }
        let was_fresh = chunk.fresh;
        if !self.transferred.is_empty() {
            self.transferred.remove(&key);
        }
        let cached = Arc::clone(&chunk);
        let previous = self.columns.insert(key, chunk);
        let changed = previous
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, &cached));
        if was_fresh {
            self.fresh.insert(key);
        } else if previous.is_some() && !self.fresh.is_empty() {
            // `fresh` only ever holds resident keys, so a brand-new key has
            // nothing to stale and the remove would be a wasted hash probe.
            // A replacement may stale the previous column's entry.
            self.fresh.remove(&key);
        }
        if let Some(loads) = &mut self.recorder_loads
            && loads.len() < crate::world::RECORDER_WRITES_KEPT
            && changed
        {
            loads.push((key, crate::world::recorder_order()));
        }
        if previous.is_none() {
            // The count is for maps without an alias (`surrounded`): under one, far-apart stored
            // columns can all name the same neighbour, past what a `u8` holds.
            if !self.alias.is_some() {
                for z in key.1 - 1..=key.1 + 1 {
                    for x in key.0 - 1..=key.0 + 1 {
                        *self.near.entry((x, z)).or_insert(0) += 1;
                    }
                }
            }
            self.revision = next_revision();
            self.record_delta(ChunkMembershipDelta::Added(key));
        } else if changed {
            self.resident_revision = next_revision();
        }
        if self.grid_mask == 0 {
            self.rebuild_grid(4);
        } else if self.columns.len() > 2048 && self.grid_shift < 7 {
            self.rebuild_grid(7);
        } else if self.columns.len() > 128 && self.grid_shift < 6 {
            self.rebuild_grid(6);
        } else {
            let idx = self.grid_idx(key.0, key.1);
            let packed = pack_key(key.0, key.1);
            let slot = &mut self.grid[idx];
            match (previous.is_none(), slot.chunk.is_none()) {
                (true, false) => self.grid_missing += 1,
                (false, true) => self.grid_missing -= 1,
                _ => {}
            }
            *slot = CachedSlot {
                key_packed: packed,
                chunk: Some(cached),
            };
        }
        previous
    }
    /// Makes the grid serve the column at `key`, which is in `columns` already (what `insert` does after it adds
    /// one): a map that was lent chunks, or got them back, reads them by `get` like any other. `new` is whether
    /// the column was not in `columns` before.
    fn cache_slot(&mut self, key: Key, new: bool) {
        let Some(cached) = self.columns.get(&key).map(Arc::clone) else {
            return;
        };
        if self.grid_mask == 0 {
            self.rebuild_grid(4);
        } else if self.columns.len() > 2048 && self.grid_shift < 7 {
            self.rebuild_grid(7);
        } else if self.columns.len() > 128 && self.grid_shift < 6 {
            self.rebuild_grid(6);
        } else {
            let idx = self.grid_idx(key.0, key.1);
            let packed = pack_key(key.0, key.1);
            let slot = &mut self.grid[idx];
            match (new, slot.chunk.is_none()) {
                (true, false) => self.grid_missing += 1,
                (false, true) => self.grid_missing -= 1,
                _ => {}
            }
            *slot = CachedSlot {
                key_packed: packed,
                chunk: Some(cached),
            };
        }
    }
    /// Takes the grid's handle on a column that has just left `columns` (what `remove` does for it), keeping
    /// the count of columns the grid does not hold exact.
    fn forget_slot(&mut self, key: Key) {
        let in_grid = self.grid_mask != 0 && {
            let idx = self.grid_idx(key.0, key.1);
            let slot = &mut self.grid[idx];
            let held = slot.chunk.is_some() && slot.key_packed == pack_key(key.0, key.1);
            if held {
                slot.chunk = None;
            }
            held
        };
        if !in_grid {
            self.grid_missing -= 1;
        }
    }
    pub fn remove(&mut self, key: &Key) -> Option<Arc<Chunk>> {
        let key = &self.canonical(*key);
        let removed_from_grid = if self.grid_mask != 0 {
            let idx = self.grid_idx(key.0, key.1);
            let slot = &mut self.grid[idx];
            if slot.chunk.is_some() && slot.key_packed == pack_key(key.0, key.1) {
                slot.chunk = None;
                true
            } else {
                false
            }
        } else {
            false
        };
        let previous = self.columns.remove(key);
        if previous.is_some() {
            self.touch(*key);
            self.fresh.remove(key);
            if !self.transferred.is_empty() {
                self.transferred.remove(key);
            }
            if !removed_from_grid {
                self.grid_missing -= 1;
            }
            debug_assert!(!self.columns.is_empty() || self.grid_missing == 0);
            if let Some(observer) = &self.attachment_observer {
                observer.unload(Holder::Chunk([key.0, key.1]));
            }
            if !self.alias.is_some() {
                for z in key.1 - 1..=key.1 + 1 {
                    for x in key.0 - 1..=key.0 + 1 {
                        if let Entry::Occupied(mut entry) = self.near.entry((x, z)) {
                            let zero = {
                                let n = entry.get_mut();
                                *n -= 1;
                                *n == 0
                            };
                            if zero {
                                entry.remove();
                            }
                        }
                    }
                }
            }
            self.revision = next_revision();
            self.resident_revision = self.revision;
            self.record_delta(ChunkMembershipDelta::Removed(*key));
        }
        previous
    }
    pub fn clear(&mut self) {
        self.touch_all();
        if !self.columns.is_empty() {
            self.unload_attachments();
            self.columns.clear();
            self.fresh.clear();
            self.transferred.clear();
            self.near.clear();
            if self.grid.len() > 4096 {
                self.grid = Box::new([]);
                self.grid_mask = 0;
                self.grid_shift = 0;
            } else if self.grid_mask != 0 {
                self.grid.fill(CachedSlot::EMPTY);
            }
            self.grid_missing = 0;
            self.revision = next_revision();
            self.resident_revision = self.revision;
            self.recent_deltas.clear();
            self.recent_deltas
                .push_back((self.revision, ChunkMembershipDelta::Reset));
            self.min_valid_revision = self.revision;
        }
    }
    /// Shrinks backing storage of resident membership tables after a large
    /// view-distance shrink settles, leaving `grid` untouched so `grid_mask` /
    /// `grid_missing` invariants stay intact (#19332).
    pub fn shrink_to_fit(&mut self) {
        if self.columns.capacity() > self.columns.len().saturating_mul(2).max(256) {
            self.columns.shrink_to_fit();
        }
        if self.near.capacity() > self.near.len().saturating_mul(2).max(256) {
            self.near.shrink_to_fit();
        }
        if self.fresh.capacity() > self.fresh.len().saturating_mul(2).max(256) {
            self.fresh.shrink_to_fit();
        }
        if self.transferred.capacity() > self.transferred.len().saturating_mul(2).max(256) {
            self.transferred.shrink_to_fit();
        }
        if self.recent_deltas.capacity() > self.recent_deltas.len().saturating_mul(2).max(256) {
            self.recent_deltas.shrink_to_fit();
        }
        if self.touched.capacity() > self.touched.len().saturating_mul(2).max(256) {
            self.touched.shrink_to_fit();
        }
    }
    /// Whether the column at `key` and its eight neighbours are all resident. With an alias the
    /// count can't tell: two resident columns can name the same neighbour, so each of the nine
    /// is looked up at the column it names.
    #[inline]
    pub fn surrounded(&self, key: Key) -> bool {
        if !self.alias.is_some() {
            return self.near.get(&key) == Some(&9);
        }
        (key.1.saturating_sub(1)..=key.1.saturating_add(1)).all(|z| {
            (key.0.saturating_sub(1)..=key.0.saturating_add(1))
                .all(|x| self.columns.contains_key(&self.canonical((x, z))))
        })
    }
    #[inline]
    pub fn has_fresh(&self) -> bool {
        !self.fresh.is_empty()
    }
    /// The fresh keys in the chunk map's own iteration order, so the spawns
    /// they drive run in the order a scan of the columns gave.
    pub fn fresh_keys_ordered(&self) -> Vec<Key> {
        if self.fresh.is_empty() {
            Vec::new()
        } else if self.fresh.len() == 1 {
            self.fresh.iter().copied().collect()
        } else {
            self.columns
                .keys()
                .filter(|k| self.fresh.contains(k))
                .copied()
                .collect()
        }
    }
    pub fn remove_fresh(&mut self, key: &Key) {
        self.fresh.remove(&self.canonical(*key));
    }
    /// Whether `key` entered this map via live region transfer (`lend` / `take_back`)
    /// rather than a fresh `insert`.
    #[inline]
    pub fn is_transferred(&self, key: &Key) -> bool {
        self.transferred.contains(&self.canonical(*key))
    }
    pub fn get_mut(&mut self, key: &Key) -> Option<&mut Arc<Chunk>> {
        let key = &self.canonical(*key);
        let chunk = self.columns.get_mut(key)?;
        touch_fields(&mut self.touched, &mut self.touched_base, *key);
        evict_grid_slot(
            &mut self.grid,
            self.grid_mask,
            self.grid_shift,
            &mut self.grid_missing,
            *key,
        );
        Some(chunk)
    }
    /// The chunks `region_of` assigns to a region, moved out into one map each (`regions` of them), for the
    /// regions' ticks on threads of their own. Updates `near`, `membership_revision`, and membership deltas on
    /// this map so resident consumers see the departure, and initializes each region map's `near` for its own
    /// columns. To a region every chunk not lent to it is not loaded.
    pub fn lend(
        &mut self,
        regions: usize,
        region_of: impl Fn(Key) -> Option<usize>,
        scope: Option<&[Key]>,
    ) -> Vec<ChunkMap> {
        let mut out: Vec<ChunkMap> = (0..regions)
            .map(|_| {
                let mut part = ChunkMap::default();
                part.attachment_observer = self.attachment_observer.clone();
                // A region's map names its columns by the level's alias, as this one does.
                part.alias = self.alias.clone();
                part
            })
            .collect();
        let mut gone = Vec::new();
        let no_alias = !self.alias.is_some();
        let (fresh, transferred, near) = (&mut self.fresh, &mut self.transferred, &mut self.near);
        let mut take = |key: Key, chunk: Arc<Chunk>| {
            let r = region_of(key).expect("extracted for its region");
            gone.push(key);
            if fresh.remove(&key) {
                out[r].fresh.insert(key);
            }
            if !transferred.is_empty() {
                transferred.remove(&key);
            }
            out[r].transferred.insert(key);
            if no_alias {
                for z in key.1 - 1..=key.1 + 1 {
                    for x in key.0 - 1..=key.0 + 1 {
                        if let Some(n) = near.get_mut(&(x, z)) {
                            *n -= 1;
                            if *n == 0 {
                                near.remove(&(x, z));
                            }
                        }
                        *out[r].near.entry((x, z)).or_insert(0) += 1;
                    }
                }
            }
            out[r].columns.insert(key, chunk);
            out[r].cache_slot(key, true);
        };
        match scope {
            // Only the chunks of `scope` can go: each is looked up, the map is not walked.
            Some(keys) => {
                for &key in keys {
                    if region_of(key).is_some()
                        && let Some(chunk) = self.columns.remove(&key)
                    {
                        take(key, chunk);
                    }
                }
            }
            None => {
                for (key, chunk) in self.columns.extract_if(|key, _| region_of(*key).is_some()) {
                    take(key, chunk);
                }
            }
        }
        // The grid kept a handle on each: a lent column must read as absent here, and a handle left behind would
        // also make the region's first write copy the whole column.
        for key in gone {
            self.forget_slot(key);
            self.revision = next_revision();
            self.record_delta(ChunkMembershipDelta::Removed(key));
        }
        out
    }
    /// The chunks [`ChunkMap::lend`] lent, or another region's chunks on merge/landing, merged back into this
    /// map. Updates `near`, `membership_revision`, and membership deltas for every newly inserted column so
    /// sculk, `tick_chunks`, creaking hearts, and `surrounded` stay in sync after region merges and landings.
    pub fn take_back(&mut self, mut lent: ChunkMap) {
        // Lending moves columns directly, so the region starts with an empty
        // touch log. Region writes invalidate the region's own path cache,
        // but the lending world's cached neighbour scans also depend on them.
        if !lent.touched.is_empty() || lent.touched_base != 0 || lent.touched_all != 0 {
            self.resident_revision = next_revision();
        }
        if lent.touched_all != 0 || lent.touched_base != 0 {
            self.touch_all();
        } else {
            // Every returned column, not only the ones touched while lent: `lend` logged none, so a consumer
            // that fell back to a full re-read during the lend rebuilt without them and would never read an
            // untouched one again.
            for key in lent.columns.keys().copied().collect::<Vec<_>>() {
                self.touch(key);
            }
        }
        self.fresh.extend(lent.fresh.drain());
        let no_alias = !self.alias.is_some();
        for (key, chunk) in lent.columns.drain() {
            let new = self.columns.insert(key, chunk).is_none();
            if new {
                if no_alias {
                    for z in key.1 - 1..=key.1 + 1 {
                        for x in key.0 - 1..=key.0 + 1 {
                            *self.near.entry((x, z)).or_insert(0) += 1;
                        }
                    }
                }
                self.transferred.insert(key);
                self.revision = next_revision();
                self.record_delta(ChunkMembershipDelta::Returned(key));
            }
            self.cache_slot(key, new);
        }
    }
    pub fn values_mut(&mut self) -> ValuesMut<'_, Key, Arc<Chunk>> {
        self.touch_all();
        self.invalidate_grid();
        self.columns.values_mut()
    }
}
impl Deref for ChunkMap {
    type Target = Columns;
    #[inline]
    fn deref(&self) -> &Columns {
        &self.columns
    }
}
impl std::ops::Index<&Key> for ChunkMap {
    type Output = Arc<Chunk>;
    #[inline(always)]
    fn index(&self, key: &Key) -> &Arc<Chunk> {
        self.get(key).expect("no entry found for key")
    }
}
impl<'a> IntoIterator for &'a ChunkMap {
    type Item = (&'a Key, &'a Arc<Chunk>);
    type IntoIter = Iter<'a, Key, Arc<Chunk>>;
    fn into_iter(self) -> Self::IntoIter {
        self.columns.iter()
    }
}
impl crate::light::LightWorld for ChunkMap {
    fn section(&self, cx: i32, s: usize, cz: i32) -> Option<&Arc<crate::chunk::Section>> {
        self.get_chunk(cx, cz)
            .filter(|c| c.lit)
            .map(|c| &c.sections[s])
    }
    fn set_section_light(&mut self, cx: i32, s: usize, cz: i32, light: crate::chunk::Light) {
        self.mutate_chunk_with((cx, cz), false, |chunk| {
            Arc::make_mut(&mut Arc::make_mut(chunk).sections[s]).light = light;
        });
    }
    fn layout(&self) -> crate::chunk::ColumnLayout {
        self.columns.layout()
    }
    fn dynamic_emission(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        let chunk = self.get_chunk(x >> 4, z >> 4)?;
        chunk
            .dynamic_emission
            .get(&chunk.dynamic_cell(x, y, z)?)
            .copied()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use horizon_core::nbt::Tag;
    use horizon_mod_runtime::attachments::{
        AttachmentCodec, AttachmentType, index::AttachmentIndex,
        observer::IndexedAttachmentObserver,
    };
    use mod_api::{AttachmentHolder, ChunkRef, DimensionKey, LevelRef, WorldEpoch};
    use std::sync::{Mutex, Weak, atomic::AtomicUsize};

    type Index = Arc<Mutex<AttachmentIndex<AttachmentHolder>>>;
    static VALUE: AttachmentType<i32> = AttachmentType {
        namespace: "chunk_test",
        name: "value",
        default: || 0,
        codec: Some(AttachmentCodec {
            encode: |n| Ok([("n".into(), Tag::Int(*n))].into()),
            decode: |form| match form.get(&"n".into()) {
                Some(Tag::Int(n)) => Ok(*n),
                _ => Err(AttachmentError::Decode),
            },
        }),
        copy_on_death: false,
        sync: false,
    };
    fn observe(map: &mut ChunkMap, index: &Index, dimension: DimensionKey) -> Arc<AtomicUsize> {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let level = LevelRef::new(WorldEpoch::new(42), dimension);
        map.observe_attachments(Arc::new(IndexedAttachmentObserver::new(
            index,
            move |holder| {
                counter.fetch_add(1, Ordering::Relaxed);
                match holder {
                    Holder::Chunk(pos) => Some(AttachmentHolder::Chunk(ChunkRef::new(level, pos))),
                    _ => None,
                }
            },
        )));
        calls
    }
    fn key() -> horizon_mod_runtime::attachments::index::AttachmentKey {
        ("chunk_test".into(), "value".into())
    }
    fn saved_chunk() -> Arc<Chunk> {
        let mut source = Attachments::default();
        VALUE.set(&mut source, Holder::Chunk([3, 5]), 7).unwrap();
        let form = source.to_nbt();
        let mut chunk = Chunk::empty(3, 5);
        chunk.saved = Some(Arc::new(crate::chunk::ChunkExtras {
            attachments: Attachments::from_nbt(form),
            ..Default::default()
        }));
        Arc::new(chunk)
    }

    #[test]
    fn chunk_attachment_residency_load_cow_unload_and_dimension_swap() {
        let index = Index::default();
        let other_index = Index::default();
        let mut map = ChunkMap::default();
        // Observer installation also handles chunks loaded before level-open.
        map.insert((3, 5), saved_chunk());
        let calls = observe(&mut map, &index, DimensionKey::OVERWORLD);
        let old = index.lock().unwrap().snapshot(&key());
        assert_eq!(old.len(), 1);
        assert_eq!(
            old[0].holder,
            AttachmentHolder::Chunk(ChunkRef::new(
                LevelRef::new(WorldEpoch::new(42), DimensionKey::OVERWORLD),
                [3, 5]
            ))
        );
        let save = map[&(3, 5)].clone();
        Arc::make_mut(map.get_mut(&(3, 5)).unwrap()).lit = true;
        crate::light::LightWorld::set_section_light(
            &mut map,
            3,
            0,
            5,
            crate::chunk::Light::Uniform(0),
        );
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(Arc::ptr_eq(&old, &index.lock().unwrap().snapshot(&key())));
        VALUE
            .set(
                map.attachments_mut(&(3, 5)).unwrap(),
                Holder::Chunk([3, 5]),
                9,
            )
            .unwrap();
        let current = index.lock().unwrap().snapshot(&key());
        assert_eq!(current[0].entry.read(&VALUE), Ok(&9));
        assert_eq!(old[0].entry.read(&VALUE), Ok(&7));
        assert_eq!(
            save.saved
                .as_ref()
                .unwrap()
                .attachments
                .entry("chunk_test", "value")
                .unwrap()
                .unwrap()
                .read(&VALUE),
            Ok(&7)
        );
        assert!(map.attachments_mut(&(3, 5)).is_ok());
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        let current_save = map[&(3, 5)].clone();
        // Unrelated extras COW detaches the map; residency must not rely on it.
        let chunk = Arc::make_mut(map.get_mut(&(3, 5)).unwrap());
        Arc::make_mut(chunk.saved.as_mut().unwrap()).last_update = 20;
        let mut other = ChunkMap::default();
        observe(&mut other, &other_index, DimensionKey::NETHER);
        other.insert((3, 5), saved_chunk());
        std::mem::swap(&mut map, &mut other);
        map.remove(&(3, 5));
        assert!(other_index.lock().unwrap().snapshot(&key()).is_empty());
        assert_eq!(index.lock().unwrap().snapshot(&key()).len(), 1);
        other.remove(&(3, 5));
        assert!(index.lock().unwrap().snapshot(&key()).is_empty());
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        assert_eq!(current[0].entry.read(&VALUE), Ok(&9));
        assert_eq!(
            current_save
                .saved
                .as_ref()
                .unwrap()
                .attachments
                .entry("chunk_test", "value")
                .unwrap()
                .unwrap()
                .read(&VALUE),
            Ok(&9)
        );
    }

    #[test]
    fn untouched_empty_chunks_do_not_register_before_attachment_access() {
        let index = Index::default();
        let mut map = ChunkMap::default();
        let calls = observe(&mut map, &index, DimensionKey::OVERWORLD);
        map.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let mut saved_empty = Chunk::empty(1, 0);
        saved_empty.saved = Some(Arc::default());
        map.insert((1, 0), Arc::new(saved_empty));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        VALUE
            .set(
                map.attachments_mut(&(0, 0)).unwrap(),
                Holder::Chunk([0, 0]),
                5,
            )
            .unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let batch = index.lock().unwrap().snapshot(&key());
        assert_eq!(batch[0].entry.read(&VALUE), Ok(&5));
    }

    #[test]
    fn chunk_replacement_clear_and_map_drop_retire_only_resident_rows() {
        let index = Index::default();
        let mut map = ChunkMap::default();
        observe(&mut map, &index, DimensionKey::OVERWORLD);
        map.insert((3, 5), saved_chunk());
        let retained = index.lock().unwrap().snapshot(&key());
        let mut replacement = Chunk::empty(3, 5);
        let mut extras = crate::chunk::ChunkExtras::default();
        VALUE
            .set(&mut extras.attachments, Holder::Chunk([3, 5]), 11)
            .unwrap();
        replacement.saved = Some(Arc::new(extras));
        map.insert((3, 5), Arc::new(replacement));
        let replaced = index.lock().unwrap().snapshot(&key());
        assert_eq!(replaced[0].entry.read(&VALUE), Ok(&11));
        map.insert((3, 5), Arc::new(Chunk::empty(3, 5)));
        assert!(index.lock().unwrap().snapshot(&key()).is_empty());
        map.insert((3, 5), saved_chunk());
        map.clear();
        assert!(index.lock().unwrap().snapshot(&key()).is_empty());
        map.insert((3, 5), saved_chunk());
        drop(map);
        assert!(index.lock().unwrap().snapshot(&key()).is_empty());
        assert_eq!(retained[0].entry.read(&VALUE), Ok(&7));
    }

    #[test]
    fn chunk_removal_clear_and_drop_release_mod_payloads_unlocked() {
        #[derive(Clone)]
        struct Probe {
            index: Weak<Mutex<AttachmentIndex<AttachmentHolder>>>,
            drops: Arc<Mutex<Vec<bool>>>,
        }
        impl Drop for Probe {
            fn drop(&mut self) {
                let unlocked = self.index.upgrade().unwrap().try_lock().is_ok();
                self.drops.lock().unwrap().push(unlocked);
            }
        }
        static PROBE: AttachmentType<Probe> = AttachmentType {
            namespace: "chunk_test",
            name: "value",
            default: || unreachable!(),
            codec: None,
            copy_on_death: false,
            sync: false,
        };
        let index = Index::default();
        let drops = Arc::new(Mutex::new(Vec::new()));
        let payload = || {
            let mut chunk = Chunk::empty(3, 5);
            let mut extras = crate::chunk::ChunkExtras::default();
            PROBE
                .set(
                    &mut extras.attachments,
                    Holder::Chunk([3, 5]),
                    Probe {
                        index: Arc::downgrade(&index),
                        drops: drops.clone(),
                    },
                )
                .unwrap();
            chunk.saved = Some(Arc::new(extras));
            Arc::new(chunk)
        };
        let mut map = ChunkMap::default();
        observe(&mut map, &index, DimensionKey::OVERWORLD);
        map.insert((3, 5), payload());
        drop(map.remove(&(3, 5)));
        map.insert((3, 5), payload());
        map.clear();
        map.insert((3, 5), payload());
        drop(map);
        assert_eq!(*drops.lock().unwrap(), [true; 3]);
    }

    #[test]
    fn lend_and_take_back_update_membership_revision_deltas_and_surrounded() {
        let mut map = ChunkMap::default();
        for z in -1..=1 {
            for x in -1..=1 {
                map.insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        assert!(map.surrounded((0, 0)));
        let before_lend = map.membership_revision();
        let mut parts = map.lend(2, |(x, _)| Some(usize::from(x >= 0)), None);
        assert_eq!(map.len(), 0);
        assert!(!map.surrounded((0, 0)));
        assert_ne!(map.membership_revision(), before_lend);
        let removed: Vec<_> = map
            .deltas_since(before_lend)
            .expect("deltas kept")
            .collect();
        assert_eq!(removed.len(), 9);
        assert!(
            removed
                .iter()
                .all(|(_, d)| matches!(d, ChunkMembershipDelta::Removed(_)))
        );

        // Neither half alone surrounds (0, 0).
        assert!(!parts[0].surrounded((0, 0)));
        assert!(!parts[1].surrounded((0, 0)));

        // Merging one region into the other (`absorber.take_back(absorbed)`) bumps revision,
        // emits `Returned` deltas, marks transferred columns, and restores `surrounded((0, 0))`
        // across the seam.
        let mut absorber = parts.remove(0);
        let absorbed = parts.remove(0);
        assert!(absorber.is_transferred(&(-1, 0)));
        assert!(absorbed.is_transferred(&(0, 0)));
        let before_merge = absorber.membership_revision();
        absorber.take_back(absorbed);
        assert_ne!(absorber.membership_revision(), before_merge);
        let returned: Vec<_> = absorber
            .deltas_since(before_merge)
            .expect("merge deltas kept")
            .collect();
        assert_eq!(returned.len(), 6);
        assert!(
            returned
                .iter()
                .all(|(_, d)| matches!(d, ChunkMembershipDelta::Returned(_)))
        );
        assert!(absorber.is_transferred(&(0, 0)));
        assert!(absorber.surrounded((0, 0)));

        // Landing back onto the original map after the region loaded a new chunk and dropped one
        // updates both `membership_revision` and `near` (`surrounded`) accurately.
        absorber.remove(&(1, 1));
        absorber.insert((2, 0), Arc::new(Chunk::empty(2, 0)));
        assert!(!absorber.is_transferred(&(2, 0)));
        let before_land = map.membership_revision();
        map.take_back(absorber);
        assert_ne!(map.membership_revision(), before_land);
        assert_eq!(map.len(), 9);
        assert!(map.is_transferred(&(0, 0)));
        assert!(
            !map.surrounded((0, 0)),
            "dropped (1, 1) must not remain counted in near"
        );
        map.insert((1, 1), Arc::new(Chunk::empty(1, 1)));
        assert!(!map.is_transferred(&(1, 1)));
        assert!(map.surrounded((0, 0)));
    }

    #[test]
    fn a_lend_scoped_to_a_region_takes_what_the_whole_walk_takes() {
        let build = || {
            let mut map = ChunkMap::default();
            for x in 0..8 {
                map.insert((x, 0), Arc::new(Chunk::empty(0, 0)));
            }
            map
        };
        // Region 0 owns chunks 2..=5; the scope names a few more that are not loaded or not its.
        let region = |(x, _): (i32, i32)| (2..=5).contains(&x).then_some(0);
        let scope = [(1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (6, 0), (50, 0)];
        let (mut walked, mut scoped) = (build(), build());
        let by_walk = walked.lend(1, region, None);
        let by_scope = scoped.lend(1, region, Some(&scope));
        let keys = |m: &ChunkMap| {
            let mut k: Vec<_> = m.keys().copied().collect();
            k.sort();
            k
        };
        assert_eq!(keys(&by_scope[0]), [(2, 0), (3, 0), (4, 0), (5, 0)]);
        assert_eq!(keys(&by_scope[0]), keys(&by_walk[0]));
        assert_eq!(keys(&scoped), keys(&walked));
        assert_eq!(keys(&scoped), [(0, 0), (1, 0), (6, 0), (7, 0)]);
        // The lookup grid agrees with the columns on both sides.
        assert!(by_scope[0].get(&(3, 0)).is_some() && scoped.get(&(3, 0)).is_none());
        assert!(scoped.get(&(1, 0)).is_some());
    }

    #[test]
    fn lent_columns_read_by_get_where_they_are_and_nowhere_else() {
        let mut map = ChunkMap::default();
        for x in 0..4 {
            map.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
        }
        let mut parts = map.lend(2, |(x, _)| Some((x / 2) as usize), None);
        // A lent column is gone from the map it left, whatever its lookup grid remembers, and found in the map it
        // went to.
        assert!(map.get(&(0, 0)).is_none());
        assert!(!map.contains_key(&(3, 0)));
        assert!(parts[0].get(&(1, 0)).is_some());
        assert!(parts[0].get(&(2, 0)).is_none());
        assert!(parts[1].contains_key(&(3, 0)));
        // A column a region edits is the edited one when it comes back, by `get` too.
        Arc::make_mut(parts[1].get_mut(&(3, 0)).unwrap()).lit = true;
        for part in parts {
            map.take_back(part);
        }
        assert!(map.get(&(3, 0)).unwrap().lit);
        assert!(!map.get(&(0, 0)).unwrap().lit);
    }

    #[test]
    fn columns_back_from_a_lend_are_all_in_the_touch_log() {
        let mut map = ChunkMap::default();
        for x in 0..3 {
            map.insert((x, 0), Arc::new(Chunk::empty(0, 0)));
        }
        let cursor = map.touch_cursor();
        let parts = map.lend(1, |_| Some(0), None);
        for part in parts {
            map.take_back(part);
        }
        // Nothing was touched while lent, yet a consumer that re-read during the lend missed these columns.
        let mut seen: Vec<_> = map
            .touched_since(cursor)
            .expect("log kept")
            .copied()
            .collect();
        seen.sort();
        assert_eq!(seen, vec![(0, 0), (1, 0), (2, 0)]);
    }

    #[test]
    fn membership_tokens_track_keys_and_map_replacement_only() {
        let mut map = ChunkMap::default();
        let empty = map.membership_revision();
        map.clear();
        map.remove(&(0, 0));
        assert_eq!(empty, map.membership_revision());
        let chunk = Arc::new(Chunk::empty(0, 0));
        map.insert((0, 0), chunk.clone());
        let inserted = map.membership_revision();
        assert_ne!(empty, inserted);
        map.insert((0, 0), chunk.clone());
        Arc::make_mut(map.get_mut(&(0, 0)).unwrap()).lit = true;
        for column in map.values_mut() {
            Arc::make_mut(column).light_loaded = true;
        }
        crate::light::LightWorld::set_section_light(
            &mut map,
            0,
            0,
            0,
            crate::chunk::Light::Uniform(0),
        );
        assert_eq!(inserted, map.membership_revision());
        map.remove(&(0, 0));
        map.insert((1, 0), chunk);
        assert_eq!(map.len(), 1);
        assert_ne!(inserted, map.membership_revision());
        let replaced = map.membership_revision();
        map.clear();
        assert_ne!(replaced, map.membership_revision());
        let cleared = map.membership_revision();
        map = ChunkMap::default();
        assert_ne!(cleared, map.membership_revision());
    }

    /// The deltas' kinds, checking the ring answers in revision order.
    fn kinds(deltas: Vec<(u64, ChunkMembershipDelta)>) -> Vec<ChunkMembershipDelta> {
        let mut last = 0;
        for (rev, _) in &deltas {
            assert!(*rev > last, "the ring answers in revision order");
            last = *rev;
        }
        deltas.into_iter().map(|(_, d)| d).collect()
    }

    /// Revision numbers are process-wide: the ones another map takes in
    /// between, and a payload-only rewrite that takes none at all, say nothing
    /// about this map's keys.
    #[test]
    fn deltas_since_ignores_revisions_other_maps_take() {
        let mut map = ChunkMap::default();
        let mut other = ChunkMap::default();
        let chunk = Arc::new(Chunk::empty(0, 0));
        map.insert((0, 0), chunk.clone());
        let seen = map.membership_revision();
        for key in [(1, 0), (2, 0), (3, 0)] {
            other.insert(key, chunk.clone());
        }
        map.insert((0, 0), Arc::new(Chunk::empty(0, 0))); // Payload only.
        map.insert((4, 0), chunk.clone());
        map.remove(&(0, 0));
        assert_eq!(
            kinds(map.deltas_since(seen).unwrap().collect()),
            [
                ChunkMembershipDelta::Added((4, 0)),
                ChunkMembershipDelta::Removed((0, 0)),
            ]
        );
        // The consumer's own revision answers, with nothing new since.
        assert!(
            map.deltas_since(map.membership_revision())
                .unwrap()
                .next()
                .is_none()
        );
        // A revision another map took in between: refused, not replayed.
        assert!(map.deltas_since(other.membership_revision()).is_none());
    }

    /// A map built ahead of the live one, its revisions interleaved with it,
    /// answering for a revision it never took: refused, so the consumer
    /// rebuilds rather than replay another map's changes.
    #[test]
    fn deltas_since_none_for_interleaved_revision_from_another_map() {
        let mut map = ChunkMap::default();
        let mut other = ChunkMap::default();
        let chunk = Arc::new(Chunk::empty(0, 0));
        map.insert((0, 0), chunk.clone());
        let seen = map.membership_revision();
        other.insert((1, 0), chunk.clone());
        let foreign = other.membership_revision();
        map.insert((2, 0), chunk.clone());
        assert!(map.deltas_since(foreign).is_none());
        assert_eq!(
            kinds(map.deltas_since(seen).unwrap().collect()),
            [ChunkMembershipDelta::Added((2, 0))]
        );
    }

    /// The ring answers for the changes it kept, and only those.
    #[test]
    fn deltas_since_none_for_a_revision_the_ring_dropped() {
        let mut map = ChunkMap::default();
        let chunk = Arc::new(Chunk::empty(0, 0));
        let created = map.membership_revision();
        let mut revisions = Vec::new();
        let changes = MAX_RECENT_DELTAS as i32 + 1;
        for i in 0..changes {
            map.insert((i, 0), chunk.clone());
            revisions.push(map.membership_revision());
        }
        let (first, kept) = revisions.split_first().unwrap();
        // The oldest change fell out with the consumer's revision: rebuild.
        assert!(map.deltas_since(created).is_none());
        assert_eq!(map.deltas_since(*first).unwrap().count(), kept.len());
    }

    /// A reset rebuilds whatever the consumer last saw, and the ring answers
    /// for what follows it.
    #[test]
    fn deltas_since_none_across_a_clear() {
        let mut map = ChunkMap::default();
        let chunk = Arc::new(Chunk::empty(0, 0));
        map.insert((0, 0), chunk.clone());
        let before = map.membership_revision();
        map.clear();
        assert!(map.deltas_since(before).is_none());
        let cleared = map.membership_revision();
        map.insert((1, 0), chunk);
        assert_eq!(
            kinds(map.deltas_since(cleared).unwrap().collect()),
            [ChunkMembershipDelta::Added((1, 0))]
        );
    }

    #[test]
    fn fresh_chunks_tracking() {
        let mut map = ChunkMap::default();
        assert!(!map.has_fresh());
        let mut chunk = Chunk::empty(1, 2);
        chunk.fresh = true;
        map.insert((1, 2), Arc::new(chunk));
        assert!(map.has_fresh());
        assert_eq!(map.fresh_keys_ordered(), vec![(1, 2)]);

        map.remove_fresh(&(1, 2));
        assert!(!map.has_fresh());

        let mut chunk2 = Chunk::empty(3, 4);
        chunk2.fresh = true;
        map.insert((3, 4), Arc::new(chunk2));
        assert!(map.has_fresh());

        map.remove(&(3, 4));
        assert!(!map.has_fresh());
    }

    #[test]
    fn fresh_keys_ordered_matches_chunk_map_iteration_order() {
        let mut map = ChunkMap::default();
        let keys = [(-5, 10), (12, -3), (0, 0), (7, 8), (-1, -1), (4, 4)];
        for (i, &key) in keys.iter().enumerate() {
            let mut chunk = Chunk::empty(key.0, key.1);
            chunk.fresh = i % 2 == 0;
            map.insert(key, Arc::new(chunk));
        }

        let ordered = map.fresh_keys_ordered();
        let expected: Vec<Key> = map
            .keys()
            .copied()
            .filter(|k| map.fresh.contains(k))
            .collect();
        assert_eq!(ordered, expected);
        assert_eq!(ordered.len(), 3);
    }

    #[test]
    fn surrounded_counts_each_neighbour_once_under_an_alias() {
        /// Only chunk 100 0 is an alias, of 0 0.
        #[derive(Debug)]
        struct One;
        impl horizon_core::chunk_alias::ChunkAlias for One {
            fn stored(&self, cx: i32, cz: i32) -> [i32; 2] {
                if (cx, cz) == (100, 0) {
                    [0, 0]
                } else {
                    [cx, cz]
                }
            }
        }
        let mut map = ChunkMap::default();
        map.set_alias(LevelAlias::new(Some(Arc::new(One))));
        for z in -1..=1 {
            for x in -1..=1 {
                map.insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        assert!(map.surrounded((0, 0)));
        // 99 0 neighbours 100 0, which names 0 0: still the same nine columns around 0 0.
        map.insert((99, 0), Arc::new(Chunk::empty(99, 0)));
        assert!(map.surrounded((0, 0)));
        // One real neighbour gone: no longer surrounded, whatever else names 0 0.
        map.remove(&(1, 0));
        assert!(!map.surrounded((0, 0)));
    }

    #[test]
    fn surrounded_follows_loads_unloads_and_clears() {
        // Brute force: the column and its eight neighbours are all resident.
        fn expected(map: &ChunkMap, (x, z): Key) -> bool {
            (-1..=1).all(|dz| (-1..=1).all(|dx| map.contains_key(&(x + dx, z + dz))))
        }
        let mut map = ChunkMap::default();
        let mut seed = 0x2545_f491_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for step in 0..4000 {
            let key = ((next() % 9) as i32 - 4, (next() % 9) as i32 - 4);
            if next() % 3 == 0 {
                map.remove(&key);
            } else {
                // Replacing a resident column changes nothing.
                map.insert(key, Arc::new(Chunk::empty(key.0, key.1)));
            }
            if step == 2500 {
                map.clear();
            }
            for x in -6..=6 {
                for z in -6..=6 {
                    assert_eq!(
                        map.surrounded((x, z)),
                        expected(&map, (x, z)),
                        "{x},{z} at {step}"
                    );
                }
            }
        }
    }

    #[test]
    fn toroidal_grid_handles_growth_collisions_cow_and_extreme_coords() {
        let mut map = ChunkMap::default();
        assert!(map.get_chunk(0, 0).is_none());
        assert!(!map.contains_key(&(0, 0)));

        // Grow through 16x16 -> 64x64 -> 128x128 with RD 32 footprint (-32..=32).
        for cz in -32..=32 {
            for cx in -32..=32 {
                let mut c = Chunk::empty(cx, cz);
                c.set(0, 64, 0, ((cx + 100) * 1000 + (cz + 100)) as u32);
                map.insert((cx, cz), Arc::new(c));
            }
        }
        assert!(
            map.grid_complete(),
            "RD 32 fits in 128x128 with no collisions"
        );
        assert_eq!(map.grid_shift, 7);
        assert_grid_invariants(&map);
        for cz in -33..=33 {
            for cx in -33..=33 {
                let expected = (-32..=32).contains(&cx) && (-32..=32).contains(&cz);
                assert_eq!(map.contains_key(&(cx, cz)), expected);
                let got = map.get_chunk(cx, cz);
                assert_eq!(got.is_some(), expected);
                if let Some(c) = got {
                    assert_eq!(c.get(0, 64, 0), ((cx + 100) * 1000 + (cz + 100)) as u32);
                }
            }
        }

        // Unshared chunks mutate in place without COW cloning in both mutate_chunk and get_mut.
        let before_ptr = Arc::as_ptr(map.get(&(0, 0)).unwrap());
        map.mutate_chunk((0, 0), |c| {
            Arc::make_mut(c).set(1, 64, 1, 66);
        });
        assert!(map.grid_complete());
        assert_eq!(Arc::as_ptr(map.get(&(0, 0)).unwrap()), before_ptr);
        assert_eq!(map.get_chunk(0, 0).unwrap().get(1, 64, 1), 66);

        let before_ptr2 = Arc::as_ptr(map.get(&(2, 2)).unwrap());
        Arc::make_mut(map.get_mut(&(2, 2)).unwrap()).set(1, 64, 1, 55);
        assert_eq!(Arc::as_ptr(map.get(&(2, 2)).unwrap()), before_ptr2);
        assert_eq!(map.get_chunk(2, 2).unwrap().get(1, 64, 1), 55);
        assert_eq!(map.grid_missing, 1);

        // Shared chunks COW cleanly via mutate_chunk and refresh the grid slot.
        let shared = map.get(&(0, 0)).unwrap().clone();
        map.mutate_chunk((0, 0), |c| {
            Arc::make_mut(c).set(1, 64, 1, 77);
        });
        assert_eq!(map.get_chunk(0, 0).unwrap().get(1, 64, 1), 77);
        assert_eq!(shared.get(1, 64, 1), 66);

        // External get_mut + COW never returns stale data.
        let shared2 = map.get(&(1, 1)).unwrap().clone();
        Arc::make_mut(map.get_mut(&(1, 1)).unwrap()).set(2, 64, 2, 88);
        assert_eq!(map.get_chunk(1, 1).unwrap().get(2, 64, 2), 88);
        assert_eq!(shared2.get(2, 64, 2), 0);
        assert_eq!(map.grid_missing, 2);

        // Toroidal collision (128 chunks apart) and large negative coordinates.
        let mut far = Chunk::empty(128, 0);
        far.set(0, 64, 0, 999);
        let far_arc = Arc::new(far);
        let far_weak = Arc::downgrade(&far_arc);
        map.insert((128, 0), far_arc);
        let neg_key = (-100_000, -100_000);
        let mut neg_chunk = Chunk::empty(neg_key.0, neg_key.1);
        neg_chunk.set(0, 64, 0, 555);
        map.insert(neg_key, Arc::new(neg_chunk));
        assert!(!map.grid_complete());
        assert_grid_invariants(&map);
        assert_eq!(map.get_chunk(0, 0).unwrap().get(1, 64, 1), 77);
        assert_eq!(map.get_chunk(128, 0).unwrap().get(0, 64, 0), 999);
        assert_eq!(
            map.get_chunk(neg_key.0, neg_key.1).unwrap().get(0, 64, 0),
            555
        );
        assert!(map.contains_key(&(0, 0)));
        assert!(map.contains_key(&(128, 0)));
        assert!(map.contains_key(&neg_key));

        // Remove & clear drop cached Arcs immediately and restore invariants.
        drop(map.remove(&(128, 0)));
        assert_eq!(far_weak.strong_count(), 0);
        assert!(!map.contains_key(&(128, 0)));
        assert!(map.get_chunk(0, 0).is_some());
        assert_grid_invariants(&map);
        map.clear();
        assert!(map.grid_complete());
        assert_grid_invariants(&map);
        assert!(!map.contains_key(&(0, 0)));
        assert!(map.get_chunk(0, 0).is_none());
    }

    fn assert_grid_invariants(map: &ChunkMap) {
        if map.grid_mask == 0 {
            assert!(map.grid.is_empty());
            assert_eq!(map.grid_shift, 0);
            assert!(map.columns.is_empty());
            assert_eq!(map.grid_missing, 0);
            assert!(map.grid_complete());
            return;
        }
        let side = 1usize << map.grid_shift;
        assert_eq!(map.grid_mask, (side - 1) as i32);
        assert_eq!(map.grid.len(), side * side);
        let mut occupied = 0usize;
        for (idx, slot) in map.grid.iter().enumerate() {
            if let Some(cached) = &slot.chunk {
                occupied += 1;
                let cx = slot.key_packed as u32 as i32;
                let cz = (slot.key_packed >> 32) as u32 as i32;
                assert_eq!(map.grid_idx(cx, cz), idx);
                let resident = map
                    .columns
                    .get(&(cx, cz))
                    .expect("cached grid slot must hold a resident chunk");
                assert!(Arc::ptr_eq(cached, resident));
            }
        }
        assert_eq!(map.grid_missing, map.columns.len() - occupied);
        assert_eq!(map.grid_complete(), map.grid_missing == 0);
        for (&key, resident) in &map.columns {
            assert!(map.contains_key(&key));
            assert!(Arc::ptr_eq(map.get(&key).unwrap(), resident));
        }
    }

    #[test]
    fn mutate_chunk_preserves_grid_complete_and_recovers_evicted_slots() {
        let mut map = ChunkMap::default();
        for cz in -8..=8 {
            for cx in -8..=8 {
                map.insert((cx, cz), Arc::new(Chunk::empty(cx, cz)));
            }
        }
        assert!(map.grid_complete());
        assert_eq!(map.grid_missing, 0);
        assert_grid_invariants(&map);

        // Live mutations via mutate_chunk keep grid_complete == true and mutate in place.
        let cursor_before = map.touch_cursor();
        let before_ptr = Arc::as_ptr(map.get(&(3, -4)).unwrap());
        let out = map.mutate_chunk((3, -4), |c| {
            let chunk = Arc::make_mut(c);
            chunk.lit = true;
            chunk.set(2, 64, 5, 42);
            7u32
        });
        assert_eq!(out, Some(7));
        assert!(map.grid_complete());
        assert_eq!(map.grid_missing, 0);
        assert_eq!(Arc::as_ptr(map.get(&(3, -4)).unwrap()), before_ptr);
        assert_eq!(map.get_chunk(3, -4).unwrap().get(2, 64, 5), 42);
        assert_eq!(
            map.touched_since(cursor_before)
                .unwrap()
                .copied()
                .collect::<Vec<_>>(),
            vec![(3, -4)]
        );

        // Absent-key mutate_chunk and get_mut neither advance touch_cursor nor break grid_complete.
        let cursor_idle = map.touch_cursor();
        let missing_res: Option<()> = map.mutate_chunk((99, 99), |_| panic!("must not run"));
        assert!(missing_res.is_none());
        assert!(map.get_mut(&(99, 99)).is_none());
        assert_eq!(map.touch_cursor(), cursor_idle);
        assert!(map.grid_complete());
        assert_grid_invariants(&map);

        // Repeated get_mut on the same key increments grid_missing only once.
        Arc::make_mut(map.get_mut(&(1, 1)).unwrap()).set(0, 64, 0, 11);
        assert_eq!(map.grid_missing, 1);
        assert!(!map.grid_complete());
        Arc::make_mut(map.get_mut(&(1, 1)).unwrap()).set(0, 64, 0, 12);
        assert_eq!(map.grid_missing, 1);
        Arc::make_mut(map.get_mut(&(-2, 5)).unwrap()).set(0, 64, 0, 13);
        assert_eq!(map.grid_missing, 2);
        assert_grid_invariants(&map);

        // mutate_chunk opportunistically refills empty slots and restores grid_complete().
        map.mutate_chunk((1, 1), |c| {
            Arc::make_mut(c).set(0, 64, 0, 14);
        });
        assert_eq!(map.grid_missing, 1);
        assert!(!map.grid_complete());
        map.mutate_chunk((-2, 5), |c| {
            Arc::make_mut(c).set(0, 64, 0, 15);
        });
        assert_eq!(map.grid_missing, 0);
        assert!(map.grid_complete());
        assert_eq!(map.get_chunk(1, 1).unwrap().get(0, 64, 0), 14);
        assert_eq!(map.get_chunk(-2, 5).unwrap().get(0, 64, 0), 15);
        assert_grid_invariants(&map);

        // A panic inside mutate_chunk leaves grid_missing exact; a later mutate_chunk restores it.
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _: Option<()> = map.mutate_chunk((0, 0), |_| panic!("intentional unwind"));
        }));
        assert!(panicked.is_err());
        assert_eq!(map.grid_missing, 1);
        assert!(!map.grid_complete());
        assert_grid_invariants(&map);
        map.mutate_chunk((0, 0), |c| {
            Arc::make_mut(c).lit = true;
        });
        assert_eq!(map.grid_missing, 0);
        assert!(map.grid_complete());
        assert_grid_invariants(&map);
    }

    #[test]
    fn sliding_window_flight_and_collisions_keep_grid_missing_exact() {
        // 64x4 active window fits in the 64x64 grid (shift = 6) with zero collisions.
        let mut map = ChunkMap::default();
        for x in 0..64 {
            for z in -2..2 {
                map.insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        assert_eq!(map.grid_shift, 6);
        assert!(map.grid_complete());
        assert_grid_invariants(&map);

        // Straight-line flight across 192 chunks: leading column collides with trailing column
        // before trailing unloads; unloading trailing must return grid_missing to 0 every step.
        for step in 0..192 {
            let lead_x = 64 + step;
            let trail_x = step;
            for z in -2..2 {
                let mut c = Chunk::empty(lead_x, z);
                c.set(0, 64, 0, (lead_x * 10 + z + 100) as u32);
                map.insert((lead_x, z), Arc::new(c));
                map.mutate_chunk((lead_x, z), |chunk| {
                    Arc::make_mut(chunk).lit = true;
                });
            }
            assert_eq!(
                map.grid_missing, 4,
                "step {step}: four trailing columns evicted"
            );
            assert!(!map.grid_complete());
            // Mutating an evicted colliding column preserves exact grid_missing.
            map.mutate_chunk((trail_x, 0), |chunk| {
                Arc::make_mut(chunk).set(1, 64, 1, 9);
            });
            assert_eq!(map.grid_missing, 4);
            // Replacing an already-resident colliding column swaps slots without double-counting.
            map.insert((trail_x, 0), Arc::new(Chunk::empty(trail_x, 0)));
            assert_eq!(map.grid_missing, 4);
            // Put lead_x back into slot, then unload trailing column.
            map.insert((lead_x, 0), Arc::new(Chunk::empty(lead_x, 0)));
            assert_eq!(map.grid_missing, 4);
            for z in -2..2 {
                assert!(map.remove(&(trail_x, z)).is_some());
            }
            assert_eq!(
                map.grid_missing, 0,
                "step {step}: flight must recover grid_complete"
            );
            assert!(map.grid_complete());
        }
        assert_grid_invariants(&map);

        // Negative-coordinate collisions and both removal orders (evicted-first vs cached-first).
        let mut neg = ChunkMap::default();
        neg.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        neg.insert((-16, 0), Arc::new(Chunk::empty(-16, 0))); // collides in 16x16 grid
        assert_eq!(neg.grid_shift, 4);
        assert_eq!(neg.grid_missing, 1);
        assert_grid_invariants(&neg);
        // Removing the evicted entry ((0, 0)) immediately restores grid_complete().
        neg.remove(&(0, 0));
        assert_eq!(neg.grid_missing, 0);
        assert!(neg.grid_complete());
        assert_grid_invariants(&neg);

        // Removing the cached colliding entry ((32, 0)) keeps grid_missing exact until restored.
        neg.insert((32, 0), Arc::new(Chunk::empty(32, 0)));
        assert_eq!(neg.grid_missing, 1);
        neg.remove(&(32, 0));
        assert_eq!(neg.grid_missing, 1);
        assert_grid_invariants(&neg);
        neg.mutate_chunk((-16, 0), |c| {
            Arc::make_mut(c).lit = true;
        });
        assert_eq!(neg.grid_missing, 0);
        assert!(neg.grid_complete());
        assert_grid_invariants(&neg);
    }

    #[test]
    fn randomized_grid_missing_invariant_across_all_operations() {
        let mut map = ChunkMap::default();
        let mut truth: FxHashMap<Key, u32> = FxHashMap::default();
        let coords = [
            0, 1, 15, 16, 17, 63, 64, 65, 127, 128, -1, -16, -64, -128, -100_000, 100_000,
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            seed >> 17
        };

        for step in 0..4000u32 {
            let key = (
                coords[(next() as usize) % coords.len()],
                coords[(next() as usize) % coords.len()],
            );
            let tag = step + 1;
            match next() % 100 {
                0..=34 => {
                    let mut c = Chunk::empty(key.0, key.1);
                    c.set(0, 64, 0, tag);
                    map.insert(key, Arc::new(c));
                    truth.insert(key, tag);
                }
                35..=54 => {
                    let removed = map.remove(&key);
                    let expected = truth.remove(&key);
                    assert_eq!(removed.is_some(), expected.is_some());
                    if let (Some(c), Some(v)) = (removed, expected) {
                        assert_eq!(c.get(0, 64, 0), v);
                    }
                }
                55..=74 => {
                    // Mix unshared in-place mutations and shared COW mutations.
                    let shared = if next().is_multiple_of(3) {
                        map.get(&key).cloned()
                    } else {
                        None
                    };
                    let got = map.mutate_chunk(key, |c| {
                        let prev = c.get(0, 64, 0);
                        Arc::make_mut(c).set(0, 64, 0, tag);
                        prev
                    });
                    drop(shared);
                    if let Some(entry) = truth.get_mut(&key) {
                        assert_eq!(got, Some(*entry));
                        *entry = tag;
                    } else {
                        assert_eq!(got, None);
                    }
                }
                75..=84 => {
                    if let Some(c) = map.get_mut(&key) {
                        Arc::make_mut(c).set(0, 64, 0, tag);
                        *truth.get_mut(&key).unwrap() = tag;
                    } else {
                        assert!(!truth.contains_key(&key));
                    }
                }
                85..=89 => {
                    let res = map.attachments_mut(&key);
                    assert_eq!(res.is_ok(), truth.contains_key(&key));
                }
                90..=94 => {
                    for c in map.values_mut() {
                        Arc::make_mut(c).set(1, 64, 1, tag);
                    }
                }
                95..=97 => {
                    map.clear();
                    truth.clear();
                }
                _ => {
                    let probe = (key.0.wrapping_add(3), key.1.wrapping_sub(5));
                    assert_eq!(map.contains_key(&probe), truth.contains_key(&probe));
                    assert_eq!(
                        map.get_chunk(probe.0, probe.1).map(|c| c.get(0, 64, 0)),
                        truth.get(&probe).copied()
                    );
                }
            }
            if step < 500 || step.is_multiple_of(10) {
                assert_grid_invariants(&map);
                assert_eq!(map.len(), truth.len());
                for (&k, &v) in &truth {
                    assert_eq!(map.get_chunk(k.0, k.1).unwrap().get(0, 64, 0), v);
                }
            }
        }
        assert_grid_invariants(&map);
    }

    /// A stand-in alias: X repeats every `.0` chunks.
    #[derive(Debug)]
    pub(crate) struct RepeatX(pub(crate) i32);
    impl horizon_core::chunk_alias::ChunkAlias for RepeatX {
        fn stored(&self, cx: i32, cz: i32) -> [i32; 2] {
            [cx.rem_euclid(self.0), cz]
        }
    }
    pub(crate) fn repeat_x(chunks: i32) -> LevelAlias {
        LevelAlias::new(Some(Arc::new(RepeatX(chunks))))
    }

    /// An aliased map stores each column once: any alias of a key reads, writes and removes the
    /// stored column, and the neighbour counts meet across the aliased edge.
    #[test]
    fn an_aliased_map_names_one_column_by_every_alias() {
        let mut map = ChunkMap::default();
        map.set_alias(repeat_x(8));
        for x in 0..8 {
            for z in -1..=1 {
                map.insert((x, z), Arc::new(Chunk::empty(x, z)));
            }
        }
        assert_eq!(map.len(), 24);
        assert!(
            map.contains_key(&(8, 0)) && map.contains_key(&(-1, 0)) && map.contains_key(&(-17, 1))
        );
        assert!(std::ptr::eq(
            &**map.get(&(9, 0)).unwrap(),
            &**map.get(&(1, 0)).unwrap()
        ));
        // Column 0's neighbours west are column 7's: all nine resident.
        assert!(map.surrounded((0, 0)) && map.surrounded((8, 0)) && map.surrounded((7, 0)));
        map.mutate_chunk((16, 0), |c| Arc::make_mut(c).fresh = true);
        assert!(map.get(&(0, 0)).unwrap().fresh);
        assert!(map.remove(&(-8, 0)).is_some());
        assert!(!map.contains_key(&(0, 0)) && !map.surrounded((1, 0)) && !map.surrounded((7, 0)));
        assert_grid_invariants(&map);
    }

    #[test]
    fn shrink_to_fit_shrinks_columns_and_near_while_keeping_grid_complete() {
        let mut map = ChunkMap::default();
        for cz in -32..=32 {
            for cx in -32..=32 {
                let mut c = Chunk::empty(cx, cz);
                c.set(0, 64, 0, ((cx + 100) * 1000 + (cz + 100)) as u32);
                map.insert((cx, cz), Arc::new(c));
            }
        }
        assert!(map.grid_complete());
        let cols_cap_peak = map.columns.capacity();
        let near_cap_peak = map.near.capacity();

        for cz in -32i32..=32 {
            for cx in -32i32..=32 {
                if cx.abs() > 4 || cz.abs() > 4 {
                    map.remove(&(cx, cz));
                }
            }
        }
        assert_eq!(map.len(), 81);
        assert!(map.grid_complete());

        map.shrink_to_fit();

        assert!(map.columns.capacity() < cols_cap_peak);
        assert!(map.near.capacity() < near_cap_peak);
        assert!(map.grid_complete());
        assert_grid_invariants(&map);
        assert!(map.surrounded((0, 0)));
        assert!(!map.surrounded((4, 4)));
        for cz in -5i32..=5 {
            for cx in -5i32..=5 {
                let kept = cx.abs() <= 4 && cz.abs() <= 4;
                assert_eq!(map.contains_key(&(cx, cz)), kept);
                if kept {
                    assert_eq!(
                        map.get_chunk(cx, cz).unwrap().get(0, 64, 0),
                        ((cx + 100) * 1000 + (cz + 100)) as u32
                    );
                }
            }
        }
    }
}
