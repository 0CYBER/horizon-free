//! Pending section mesh upload queue and slab storage.
use crate::{
    chunk_map::ChunkMembershipDelta,
    fast_hash::{FxHashMap, FxHashSet},
    mesher::SectionMesh,
};
use std::collections::BinaryHeap;

#[inline]
pub(super) fn section_distance_sq(origin: ((i32, i32), i32), key: (i32, i32, i32)) -> u32 {
    let ((cx, cz), cam_y) = origin;
    let dx = (i64::from(key.0) - i64::from(cx)).unsigned_abs();
    let dy = (i64::from(key.1) - i64::from(cam_y)).unsigned_abs();
    let dz = (i64::from(key.2) - i64::from(cz)).unsigned_abs();
    // Queued sections sit within a few thousand chunks of the centre, so
    // their squares and sum fit a u64 with room to spare and only the final
    // narrowing can saturate. The unchecked path stays exact; offsets past
    // it (only extreme coordinates reach it) take the saturating one.
    if dx < 65536 && dy < 65536 && dz < 65536 {
        return ((dx * dx + dy * dy + dz * dz).min(u64::from(u32::MAX))) as u32;
    }
    let dist_sq = dx
        .saturating_mul(dx)
        .saturating_add(dy.saturating_mul(dy))
        .saturating_add(dz.saturating_mul(dz));
    u32::try_from(dist_sq).unwrap_or(u32::MAX)
}

/// Estimated GPU upload size in bytes for a queued section mesh: uses the
/// compact `packed` solid buffer (`24` bytes per record) when present,
/// otherwise `solid` vertices, plus `translucent` vertices.
pub fn upload_mesh_bytes(mesh: &SectionMesh) -> u64 {
    let solid = if !mesh.packed.is_empty() {
        (mesh.packed.len() as u64).saturating_mul(std::mem::size_of::<[u32; 6]>() as u64)
    } else {
        (mesh.solid.len() as u64)
            .saturating_mul(std::mem::size_of::<crate::mesher::TerrainVertex>() as u64)
    };
    let translucent = (mesh.translucent.len() as u64)
        .saturating_mul(std::mem::size_of::<crate::mesher::TerrainVertex>() as u64);
    solid.saturating_add(translucent)
}

pub(super) const MESH_SLAB_CHUNK_SHIFT: u32 = 8;
pub(super) const MESH_SLAB_CHUNK_SIZE: usize = 1 << MESH_SLAB_CHUNK_SHIFT;
pub(super) const MESH_SLAB_CHUNK_MASK: usize = MESH_SLAB_CHUNK_SIZE - 1;

/// Chunked slot storage for queued [`SectionMesh`] payloads so
/// [`PendingUploads`]'s hash map holds only compact 16-byte `(key, slot)`
/// entries instead of ~400-byte inline `SectionMesh` structs. Fixed-size
/// chunks never reallocate or copy existing meshes when growing, and freed
/// slots are reused in LIFO order without per-mesh heap allocations.
#[derive(Default)]
pub(super) struct MeshSlab {
    pub(super) chunks: Vec<Vec<Option<SectionMesh>>>,
    pub(super) free: Vec<u32>,
}

impl MeshSlab {
    #[inline(always)]
    pub(super) fn insert(&mut self, mesh: SectionMesh) -> u32 {
        if let Some(slot) = self.free.pop() {
            let chunk = (slot >> MESH_SLAB_CHUNK_SHIFT) as usize;
            let offset = (slot as usize) & MESH_SLAB_CHUNK_MASK;
            let entry = &mut self.chunks[chunk][offset];
            debug_assert!(
                entry.is_none(),
                "reusing live PendingUploads slab slot {slot}"
            );
            *entry = Some(mesh);
            return slot;
        }
        self.insert_fresh(mesh)
    }

    #[cold]
    pub(super) fn alloc_chunk(&mut self) {
        self.chunks.push(Vec::with_capacity(MESH_SLAB_CHUNK_SIZE));
    }

    #[inline(always)]
    pub(super) fn insert_fresh(&mut self, mesh: SectionMesh) -> u32 {
        let need_new = self
            .chunks
            .last()
            .is_none_or(|chunk| chunk.len() == MESH_SLAB_CHUNK_SIZE);
        if need_new {
            self.alloc_chunk();
        }
        let chunk_idx = self.chunks.len() - 1;
        let chunk = &mut self.chunks[chunk_idx];
        let offset = chunk.len();
        chunk.push(Some(mesh));
        u32::try_from((chunk_idx << MESH_SLAB_CHUNK_SHIFT) | offset)
            .expect("PendingUploads slab exceeded u32::MAX slots")
    }

    #[inline(always)]
    pub(super) fn get(&self, slot: u32) -> Option<&SectionMesh> {
        let chunk = (slot >> MESH_SLAB_CHUNK_SHIFT) as usize;
        let offset = (slot as usize) & MESH_SLAB_CHUNK_MASK;
        self.chunks[chunk][offset].as_ref()
    }

    #[inline(always)]
    pub(super) fn replace(&mut self, slot: u32, mesh: SectionMesh) -> Option<SectionMesh> {
        let chunk = (slot >> MESH_SLAB_CHUNK_SHIFT) as usize;
        let offset = (slot as usize) & MESH_SLAB_CHUNK_MASK;
        self.chunks[chunk][offset].replace(mesh)
    }

    #[inline(always)]
    pub(super) fn take_raw(&mut self, slot: u32) -> Option<SectionMesh> {
        let chunk = (slot >> MESH_SLAB_CHUNK_SHIFT) as usize;
        let offset = (slot as usize) & MESH_SLAB_CHUNK_MASK;
        self.chunks[chunk][offset].take()
    }

    #[inline(always)]
    pub(super) fn take(&mut self, slot: u32) -> Option<SectionMesh> {
        let mesh = self.take_raw(slot);
        debug_assert!(
            mesh.is_some(),
            "double-take of PendingUploads slab slot {slot}"
        );
        if mesh.is_some() {
            self.free.push(slot);
        }
        mesh
    }

    pub(super) fn clear(&mut self) {
        self.chunks.clear();
        self.free.clear();
    }

    pub(super) fn shrink_to_fit_empty(&mut self) {
        self.clear();
        self.chunks.shrink_to_fit();
        self.free.shrink_to_fit();
    }

    pub(super) fn shrink_to_fit_compacted(&mut self) {
        for chunk in &mut self.chunks {
            chunk.shrink_to_fit();
        }
        self.chunks.shrink_to_fit();
        self.free.shrink_to_fit();
    }
}

pub(super) type UploadPriority = std::cmp::Reverse<(u32, (i32, i32, i32))>;

/// Section meshes queued for budgeted or frame-paced GPU upload, indexed by a
/// compact 16-byte `(key, slot)` hash map backed by a swap-free chunked slab
/// (`O(1)` dedup/membership without copying large `SectionMesh` values during
/// table scans or rehashes) and prioritized nearest first via a 16-byte
/// min-heap rebuilt only when `(centre, cam_y)` changes or tombstones exceed a
/// bounded threshold.
#[derive(Default)]
pub struct PendingUploads {
    pub(super) index: FxHashMap<(i32, i32, i32), u32>,
    pub(super) slots: MeshSlab,
    pub(super) heap: BinaryHeap<UploadPriority>,
    pub(super) origin: Option<((i32, i32), i32)>,
    pub(super) chunks_revision: u64,
}

impl PendingUploads {
    /// Creates an empty upload queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of live section meshes currently waiting to upload.
    #[inline]
    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// Whether no live section meshes are waiting to upload.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// Whether `key` has a mesh waiting to upload (`O(1)`).
    #[inline]
    pub fn contains(&self, key: &(i32, i32, i32)) -> bool {
        self.index.contains_key(key)
    }

    /// Discard all queued meshes and reset cached priority state.
    pub fn clear(&mut self) {
        self.index.clear();
        self.slots.clear();
        self.heap.clear();
        self.origin = None;
        self.chunks_revision = 0;
    }

    /// Gives back the capacity the queue grew to at the peak view: a render distance that went
    /// down leaves a map and a heap sized for the view that is no longer there (#19332).
    pub fn shrink_to_fit(&mut self) {
        if self.index.is_empty() {
            self.slots.shrink_to_fit_empty();
        } else {
            let mut compacted = MeshSlab::default();
            for slot in self.index.values_mut() {
                if let Some(mesh) = self.slots.take_raw(*slot) {
                    *slot = compacted.insert(mesh);
                }
            }
            compacted.shrink_to_fit_compacted();
            self.slots = compacted;
        }
        self.index.shrink_to_fit();
        self.heap.shrink_to_fit();
    }

    /// Drain all queued `(key, mesh)` pairs for off-thread disposal via
    /// [`Streaming::free`], resetting cached priority state.
    pub fn take_all(&mut self) -> Vec<((i32, i32, i32), SectionMesh)> {
        self.heap.clear();
        self.origin = None;
        self.chunks_revision = 0;
        let mut drained = Vec::with_capacity(self.index.len());
        for (key, slot) in self.index.drain() {
            if let Some(mesh) = self.slots.take_raw(slot) {
                drained.push((key, mesh));
            }
        }
        self.slots.clear();
        drained
    }

    /// Remove any queued meshes for `keys`, pushing them into `spent` for
    /// off-thread disposal. Tombstones are compacted once dead entries outgrow
    /// live ones.
    pub fn remove_keys(
        &mut self,
        keys: impl IntoIterator<Item = (i32, i32, i32)>,
        spent: &mut Vec<((i32, i32, i32), SectionMesh)>,
    ) {
        if self.index.is_empty() {
            return;
        }
        for key in keys {
            if let Some(slot) = self.index.remove(&key)
                && let Some(mesh) = self.slots.take(slot)
            {
                spent.push((key, mesh));
            }
        }
        self.maybe_compact_heap();
    }

    /// Prune queued sections belonging to any column in `unloaded`, pushing
    /// their meshes into `spent`.
    pub fn remove_columns(
        &mut self,
        unloaded: &FxHashSet<(i32, i32)>,
        spent: &mut Vec<((i32, i32, i32), SectionMesh)>,
    ) {
        if self.index.is_empty() || unloaded.is_empty() {
            return;
        }
        let slots = &mut self.slots;
        self.index.retain(|&k, &mut slot| {
            if unloaded.contains(&(k.0, k.2)) {
                if let Some(mesh) = slots.take(slot) {
                    spent.push((k, mesh));
                }
                false
            } else {
                true
            }
        });
        self.maybe_compact_heap();
    }

    /// Merge incoming `uploads` against `chunks` for `origin = (centre, cam_y)`,
    /// using [`crate::chunk_map::ChunkMap::deltas_since`] to skip scanning
    /// existing entries when no chunk columns were removed since the last frame.
    pub fn push_batch_for_chunks(
        &mut self,
        uploads: Vec<((i32, i32, i32), SectionMesh)>,
        chunks: &crate::chunk_map::ChunkMap,
        origin: ((i32, i32), i32),
        spent: &mut Vec<((i32, i32, i32), SectionMesh)>,
    ) {
        let rev = chunks.membership_revision();
        let prune_existing = !self.index.is_empty()
            && self.chunks_revision != rev
            && chunks
                .deltas_since(self.chunks_revision)
                .is_none_or(|mut deltas| {
                    deltas.any(|(_, delta)| matches!(delta, ChunkMembershipDelta::Removed(_)))
                });
        self.chunks_revision = rev;
        self.push_batch(
            uploads,
            |k| chunks.contains_key(&(k.0, k.2)),
            origin,
            prune_existing,
            spent,
        );
    }

    /// Merge incoming `uploads` for `origin = (centre, cam_y)`.
    ///
    /// Incoming meshes whose chunk is not `loaded` are pushed into `spent`.
    /// Existing queued meshes failing `loaded` are pruned into `spent` when
    /// `prune_existing` is true or `origin` changed. A newer mesh for an
    /// already-queued section replaces it and pushes the old mesh into `spent`.
    /// The 16-byte min-heap is rebuilt in `O(N)` only when `origin` changed or
    /// tombstones exceed the bounded compaction threshold.
    pub fn push_batch(
        &mut self,
        uploads: Vec<((i32, i32, i32), SectionMesh)>,
        mut loaded: impl FnMut(&(i32, i32, i32)) -> bool,
        origin: ((i32, i32), i32),
        prune_existing: bool,
        spent: &mut Vec<((i32, i32, i32), SectionMesh)>,
    ) {
        // When the origin moves, build the new heap during the prune and
        // insert passes so we never have to scan the surviving keys again.
        let mut rebuild = (self.origin != Some(origin))
            .then(|| self.take_heap_storage(self.index.len().saturating_add(uploads.len())));
        if (rebuild.is_some() || prune_existing) && !self.index.is_empty() {
            let slots = &mut self.slots;
            self.index.retain(|&k, &mut slot| {
                if loaded(&k) {
                    if let Some(entries) = &mut rebuild {
                        entries.push(std::cmp::Reverse((section_distance_sq(origin, k), k)));
                    }
                    true
                } else {
                    if let Some(mesh) = slots.take(slot) {
                        spent.push((k, mesh));
                    }
                    false
                }
            });
        }
        for (key, mesh) in uploads {
            if !loaded(&key) {
                spent.push((key, mesh));
                continue;
            }
            match self.index.entry(key) {
                std::collections::hash_map::Entry::Occupied(entry) => {
                    if let Some(old) = self.slots.replace(*entry.get(), mesh) {
                        spent.push((key, old));
                    }
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let slot = self.slots.insert(mesh);
                    entry.insert(slot);
                    let priority = std::cmp::Reverse((section_distance_sq(origin, key), key));
                    if let Some(entries) = &mut rebuild {
                        entries.push(priority);
                    } else {
                        self.heap.push(priority);
                    }
                }
            }
        }
        if let Some(entries) = rebuild {
            self.origin = Some(origin);
            self.heap = BinaryHeap::from(entries);
        } else {
            self.maybe_compact_heap();
        }
    }

    /// Return the nearest live queued section and its mesh without removing it,
    /// discarding any stale tombstones at the top of the heap.
    pub fn peek_nearest(&mut self) -> Option<((i32, i32, i32), &SectionMesh)> {
        while let Some(&std::cmp::Reverse((_, key))) = self.heap.peek() {
            if let Some(&slot) = self.index.get(&key) {
                return self.slots.get(slot).map(|mesh| (key, mesh));
            }
            self.heap.pop();
        }
        None
    }

    /// Remove and return the nearest live queued section and its mesh,
    /// discarding any stale tombstones encountered along the way.
    pub fn pop_nearest(&mut self) -> Option<((i32, i32, i32), SectionMesh)> {
        while let Some(std::cmp::Reverse((_, key))) = self.heap.pop() {
            if let Some(slot) = self.index.remove(&key) {
                let mesh = self.slots.take(slot);
                if self.index.is_empty() {
                    self.heap.clear();
                }
                if let Some(mesh) = mesh {
                    return Some((key, mesh));
                }
            }
        }
        None
    }

    pub(super) fn take_heap_storage(&mut self, needed: usize) -> Vec<UploadPriority> {
        let mut entries = std::mem::take(&mut self.heap).into_vec();
        entries.clear();
        if entries.capacity() > 4096 && entries.capacity() > needed.saturating_mul(4) {
            entries.shrink_to(needed.max(256));
        }
        entries.reserve(needed);
        entries
    }

    pub(super) fn rebuild_heap(&mut self, origin: ((i32, i32), i32)) {
        self.origin = Some(origin);
        let mut entries = self.take_heap_storage(self.index.len());
        entries.extend(
            self.index
                .keys()
                .map(|&key| std::cmp::Reverse((section_distance_sq(origin, key), key))),
        );
        self.heap = BinaryHeap::from(entries);
    }

    pub(super) fn maybe_compact_heap(&mut self) {
        if self.index.is_empty() {
            self.heap.clear();
            return;
        }
        if self.heap.len() > self.index.len().saturating_mul(2).saturating_add(64)
            && let Some(origin) = self.origin
        {
            self.rebuild_heap(origin);
        }
    }
}
