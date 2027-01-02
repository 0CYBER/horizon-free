//! Tile invalidation, neighbor dirty propagation, and chunk observation/detail ingestion.
use super::*;
use crate::{blocks::BlockFacts, chunk::Chunk};
use std::sync::{Arc, atomic::Ordering};

/// Every side of a tile's footprint (`mark_data_changed`).
pub(super) const ALL_SIDES: u8 = 0b1111;
/// The sides of a tile (bit 0 west, 1 east, 2 north, 3 south) that cell `index`
/// lies on. A neighbouring mesh reads only the cells across its own edge.
pub(super) fn border_sides(index: usize) -> u8 {
    let (x, z) = (index % CELLS, index / CELLS);
    u8::from(x == 0)
        | u8::from(x == CELLS - 1) << 1
        | u8::from(z == 0) << 2
        | u8::from(z == CELLS - 1) << 3
}

impl Lod {
    /// Marks an active tile for remeshing. Versioned so a result from an
    /// older batch can never overwrite a newer one.
    pub(super) fn cancel_mesh(&mut self, key: TileKey) {
        if let Some(token) = self.mesh_cancel.remove(&key) {
            token.store(true, Ordering::Release);
            self.shared.mesh_wake.notify_all();
        }
    }
    pub(super) fn mark_mesh(&mut self, key: TileKey) {
        if !self.active.contains(&key) {
            return;
        }
        if !self.marking_detail {
            self.refining.remove(&key);
        } else if !self.dirty.contains_key(&key)
            && self.shown_version.contains_key(&key)
            && let Some(&sent) = self.mesh_version.get(&key)
        {
            self.refining.insert(key, sent);
        }
        let version = self.next_version;
        self.next_version += 1;
        self.dirty.insert(key, version);
        self.mesh_version.insert(key, version);
        if self.refining.contains_key(&key) {
            return;
        }
        self.meshed.remove(&key);
        self.unmeshed.insert(key);
    }
    /// The tile's selection changed: its own mesh, every selected fallback
    /// ancestor that clips around its footprint, and its face neighbours.
    pub(super) fn mark_selection_changed(&mut self, key: TileKey) {
        self.mark_mesh(key);
        // A fallback ancestor's mesh is clipped around this tile.
        let mut node = key;
        while node.level < MAX_LEVEL {
            node = node.parent();
            if self.active.contains(&node) {
                self.mark_mesh(node);
            }
        }
        self.mark_side_neighbors_of(key, ALL_SIDES);
        self.mark_active_descendants(key);
    }
    /// The tile's columns changed but its footprint did not. A fallback
    /// ancestor clips around footprints, not column values, so only the tile
    /// and the neighbours whose edge columns read it need remeshing.
    ///
    /// `sides`: the footprint's sides whose border columns changed (bit 0 the
    /// west, 1 east, 2 north, 3 south: `border_changes`). A neighbour's mesh
    /// reads only the one column across its edge (`Snapshot::mesh_input`), so a
    /// change inside the tile leaves its neighbours' meshes as they are.
    pub(super) fn mark_data_changed(&mut self, key: TileKey, sides: u8) {
        self.mark_mesh(key);
        self.mark_side_neighbors_of(key, sides);
        if self.active.contains(&key) {
            self.mark_active_descendants(key);
        }
    }
    /// An active descendant's edge columns can resolve to this tile when the
    /// finer tile it faces is not selected; its mesh must follow this one.
    pub(super) fn mark_active_descendants(&mut self, key: TileKey) {
        if !self.plan.split.contains(&key) {
            return;
        }
        for child in key.children() {
            if !self.plan.nodes.contains(&child) {
                continue;
            }
            if self.active.contains(&child) {
                self.mark_mesh(child);
            }
            self.mark_active_descendants(child);
        }
    }
    /// Neighbours only along the sides this footprint touches: a large
    /// changed tile otherwise marks the whole world.
    pub(super) fn mark_side_neighbors_of(&mut self, key: TileKey, sides: u8) {
        let [kx, _, kz] = key.origin();
        let size = key.size();
        let mut node = key;
        loop {
            let [nx, _, nz] = node.origin();
            let extent = node.size();
            if kx == nx && sides & 1 != 0 {
                self.mark_side_neighbors(node, 0, key);
            }
            if kx + size == nx + extent && sides & 2 != 0 {
                self.mark_side_neighbors(node, 1, key);
            }
            if kz == nz && sides & 4 != 0 {
                self.mark_side_neighbors(node, 2, key);
            }
            if kz + size == nz + extent && sides & 8 != 0 {
                self.mark_side_neighbors(node, 3, key);
            }
            if node.level == MAX_LEVEL {
                break;
            }
            node = node.parent();
        }
    }
    /// The interval a tile covers along the edge of `side` (west/east run
    /// along z, north/south along x).
    pub(super) fn side_interval(key: TileKey, side: usize) -> (i32, i32) {
        let [x, _, z] = key.origin();
        if side < 2 {
            (z, z + key.size())
        } else {
            (x, x + key.size())
        }
    }
    pub(super) fn side_overlaps(candidate: TileKey, side: usize, changed: TileKey) -> bool {
        let (c0, c1) = Self::side_interval(candidate, side);
        let (k0, k1) = Self::side_interval(changed, side);
        c0 < k1 && k0 < c1
    }
    /// Whether `child` sits on the face of `parent` shared with the tile the
    /// walk came from. Children behind that face are not adjacent to it.
    pub(super) fn side_flush(child: TileKey, side: usize, parent: TileKey) -> bool {
        let (cs, ps) = (child.size(), parent.size());
        match side {
            0 => (child.x + 1) * cs == (parent.x + 1) * ps,
            1 => child.x * cs == parent.x * ps,
            2 => (child.z + 1) * cs == (parent.z + 1) * ps,
            _ => child.z * cs == parent.z * ps,
        }
    }
    /// The selected tiles across one side of `node`, descending only through
    /// split neighbours that face the changed footprint.
    pub(super) fn mark_side_neighbors(&mut self, node: TileKey, side: usize, changed: TileKey) {
        let (dx, dz) = match side {
            0 => (-1, 0),
            1 => (1, 0),
            2 => (0, -1),
            _ => (0, 1),
        };
        let neighbor = TileKey {
            x: node.x + dx,
            z: node.z + dz,
            level: node.level,
        };
        self.mark_neighbor_tree(neighbor, side, changed);
    }
    pub(super) fn mark_neighbor_tree(&mut self, neighbor: TileKey, side: usize, changed: TileKey) {
        if !self.plan.nodes.contains(&neighbor) {
            return;
        }
        if self.active.contains(&neighbor) {
            self.mark_mesh(neighbor);
        }
        if self.plan.split.contains(&neighbor) {
            for child in neighbor.children() {
                if Self::side_flush(child, side, neighbor)
                    && Self::side_overlaps(child, side, changed)
                {
                    self.mark_neighbor_tree(child, side, changed);
                }
            }
        }
    }
    /// `Plan::select` as a cached state: a node is complete when its ready
    /// subtree can stand alone, and active when its own mesh is drawn.
    pub(super) fn evaluate(&self, key: TileKey) -> (bool, bool) {
        let present = self.ready.contains_key(&key);
        // Covered level-0 stand-ins complete their parent but are never drawn.
        let ready = present && !(key.level == 0 && self.covered.contains(&(key.x, key.z)));
        // As `Plan::select`: a ready split tile away from the seam is a
        // complete stand-in even while its children are still incomplete,
        // so no second fallback is drawn above it.
        let (complete, active) = if self.plan.split.contains(&key) {
            let children = key.children().into_iter().all(|child| {
                !self.plan.nodes.contains(&child)
                    || self.complete.get(&child).copied().unwrap_or(false)
            });
            // At the seam only one already drawn does: a larger render distance splits the
            // tiles past the old edge, and dropped at once they left a ring of nothing there
            // until their children were in (#31925). Not one of cells wider than a chunk.
            let drawn = key.level <= RETURN_FINE_LEVEL && self.shown_version.contains_key(&key);
            let ready = ready && (drawn || self.plan.stands_in(key));
            (children || ready, ready && !children)
        } else {
            (present, ready)
        };
        (complete, active)
    }
    /// Re-evaluates `key` and its ancestors after its readiness or coverage
    /// changed. Work is O(tree depth), not O(plan), per finished sample.
    pub(super) fn refresh_path(&mut self, key: TileKey) {
        let mut node = key;
        loop {
            if !self.plan.nodes.contains(&node) {
                break;
            }
            let (complete, active) = self.evaluate(node);
            let old = self.complete.insert(node, complete);
            let was_active = self.active.contains(&node);
            if active != was_active {
                if active {
                    self.active.insert(node);
                    self.sync_sample(node);
                    self.removed_pending.remove(&node);
                } else {
                    self.active.remove(&node);
                    self.sync_sample(node);
                    self.removed_pending.insert(node);
                    self.cancel_mesh(node);
                    self.mesh_version.remove(&node);
                    self.shown_version.remove(&node);
                    if let Some(hashes) = &mut self.mesh_hashes {
                        hashes.remove(&node);
                    }
                    self.meshed.remove(&node);
                    self.unmeshed.remove(&node);
                    self.dirty.remove(&node);
                    self.refining.remove(&node);
                    self.transfer_cutout_wait(node);
                }
            }
            // A pure completion change on an undrawn node changes no mesh;
            // only the ancestors' own transitions can. Marking descendants
            // here made tree completion remesh the whole view.
            if active != was_active {
                self.mark_selection_changed(node);
            }
            if old == Some(complete) || node.level >= MAX_LEVEL {
                break;
            }
            node = node.parent();
        }
    }
    /// New or replaced samples for `key`. `existed`: its old data was drawn,
    /// so the tile and its edge neighbours must be remeshed; a new tile is
    /// already dirty through its selection change.
    pub(super) fn refresh_ready(&mut self, key: TileKey, existed: bool) {
        self.refresh_path(key);
        if existed {
            self.mark_data_changed(key, ALL_SIDES);
        }
    }
    pub fn invalidate_chunk(&mut self, x: i32, z: i32) {
        // The tiles touching the chunk: a few per level, not every active one.
        for level in 0..=MAX_LEVEL {
            let size = 16 << level;
            for kz in (z * 16).div_euclid(size) - 1..=((z + 1) * 16).div_euclid(size) {
                for kx in (x * 16).div_euclid(size) - 1..=((x + 1) * 16).div_euclid(size) {
                    let key = TileKey {
                        x: kx,
                        z: kz,
                        level,
                    };
                    let [ox, _, oz] = key.origin();
                    if x * 16 <= ox + size
                        && (x + 1) * 16 >= ox
                        && z * 16 <= oz + size
                        && (z + 1) * 16 >= oz
                        && self.active.contains(&key)
                    {
                        self.mark_mesh(key);
                    }
                }
            }
        }
    }
    /// The source has new data for the blocks `[x0, z0, x1, z1)`, drawn in
    /// cells `widths` `(min, max)` blocks wide: the tiles of those cells over
    /// them or beside (`refreshed_by`) are sampled again, and their chunks'
    /// detail asked again, but for the chunks seen in the world. A tile whose
    /// new samples are the old ones isn't meshed again.
    pub fn refresh(&mut self, area: [i32; 4], widths: (i32, i32)) {
        self.refreshes += 1;
        if self.refreshed.len() >= MAX_REFRESHED {
            self.refreshed.pop_front();
        }
        // Detail is of cells up to a chunk wide, which read a block around:
        // a chunk around is plenty.
        let m = 16;
        let [x0, z0, x1, z1] = area;
        self.refreshed.push_back((
            self.refreshes,
            [
                x0.saturating_sub(m),
                z0.saturating_sub(m),
                x1.saturating_add(m),
                z1.saturating_add(m),
            ],
        ));
        // Tiles waiting out a retry are asked again now.
        let retrying = self.retry.len();
        self.retry.retain(|key, _| !key.refreshed_by(area, widths));
        if self.retry.len() != retrying {
            self.wanted_stale = true;
        }
        // Kept tiles there are as old: sampled again if the plan wants them.
        self.kept.forget(|key, _| key.refreshed_by(area, widths));
        // A first sample in flight read the old data too.
        let keys: Vec<_> = self
            .ready
            .keys()
            .chain(self.pending.iter())
            .copied()
            .filter(|key| {
                key.refreshed_by(area, widths)
                    && !(key.level == 0 && self.covered.contains(&(key.x, key.z)))
            })
            .collect();
        for key in keys {
            self.mark_stale(key);
            if let Some(mask) = self.detail_masks.get_mut(&key) {
                let area = TileKey::around(area, key.size() / CELLS as i32);
                forget_detail(key, area, mask, |chunk| self.saved.contains_key(&chunk));
            }
        }
    }
    /// Whether chunk `(cx, cz)` was under a `refresh` after request `asked`
    /// (or one too old to tell).
    pub(super) fn refreshed_since(&self, (cx, cz): (i32, i32), asked: u64) -> bool {
        if asked >= self.refreshes {
            return false;
        }
        let oldest = self.refreshed.front().map_or(u64::MAX, |&(n, _)| n);
        asked + 1 < oldest
            || self.refreshed.iter().any(|&(n, [x0, z0, x1, z1])| {
                n > asked
                    && cx * 16 < x1
                    && (cx + 1) * 16 > x0
                    && cz * 16 < z1
                    && (cz + 1) * 16 > z0
            })
    }
    /// The tile's samples lack data its source has now: sampled again, the
    /// old ones drawn meanwhile, and once more after a sample in flight.
    pub(super) fn mark_stale(&mut self, key: TileKey) {
        self.stale.insert(key);
        self.wanted_stale = true;
        if self.pending.contains(&key) {
            self.restale.insert(key);
        }
    }
    /// Capture actual block columns, including canopy gaps and material
    /// layers: the worker summarizes the chunk (`summarize`, a few
    /// milliseconds a chunk, and its reductions), then `finish_observed`
    /// keeps it. Called for a chunk leaving the near area (unloaded, or
    /// asked for by `take_summary_asks`), not for every chunk that arrives,
    /// unless `summarizes_arrivals`.
    pub fn observe(&mut self, chunk: &Chunk, facts: &BlockFacts) {
        self.shared.kinds.get_or_init(|| state_kinds(facts));
        let key = (chunk.x, chunk.z);
        self.summary_asks.remove(&key);
        let snapshot = ObservedChunk::from_chunk(chunk);
        let replaced = self.shared.observed.lock().unwrap().insert(key, snapshot);
        let already_queued = replaced.is_some();
        drop(replaced);
        if !already_queued {
            // One `Done::Observed` comes back per job queued here.
            *self.summarizing.entry(key).or_default() += 1;
            self.shared
                .jobs
                .lock()
                .unwrap()
                .push_back(Job::Observe(key));
            self.shared.wake.notify_all();
        }
    }
    /// Whether every resident chunk is summarized as it arrives and as it
    /// changes: the source keeps the summaries (`LodSource::keeps_observed`,
    /// a server's terrain), so one never summarized would be missing from it
    /// after the game quits, and it has nothing else to draw there. Other
    /// sources draw a chunk under the near area from nothing (it is covered)
    /// and summarize it once it leaves.
    pub fn summarizes_arrivals(&self) -> bool {
        self.keeps_observed
    }
    /// Up to `limit` columns that left the full-detail area and still need a
    /// summary in the current far plan: the game summarizes those still
    /// resident (`observe`) within `OBSERVE_AHEAD` before their full-detail
    /// meshes can retire. Deferred columns stay queued for subsequent ticks.
    pub fn take_summary_asks(&mut self, limit: usize) -> Vec<(i32, i32)> {
        if limit == 0 || self.summary_asks.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(limit.min(self.summary_asks.len()));
        let mut drop = Vec::new();
        for &column in &self.summary_asks {
            if !self.plan.needs_summary(column) {
                drop.push(column);
                continue;
            }
            out.push(column);
            if out.len() == limit {
                break;
            }
        }
        for column in drop {
            self.summary_asks.remove(&column);
        }
        for &column in &out {
            self.summary_asks.remove(&column);
        }
        out
    }
    /// Whether the column's own summary is asked for or queued.
    pub(super) fn summary_on_its_way(&self, column: (i32, i32)) -> bool {
        self.summary_asks.contains(&column) || self.summarizing.contains_key(&column)
    }
    /// Chunks waiting for the worker to summarize them. The snapshot shares
    /// sections but not the outer `Chunk`, so callers hand over a few at a
    /// time (`OBSERVE_AHEAD`) to bound how long those sections stay pinned.
    pub fn observing(&self) -> usize {
        self.shared.observed.lock().unwrap().len()
    }
    /// Whether tiles new to the plan are being sampled: far terrain on its way,
    /// meshed as soon as it is.
    pub fn sampling(&self) -> bool {
        !self.pending.is_empty()
    }
    /// Whether tiles that left the selection are still waiting on replacement
    /// meshes (`removed_pending`) or ready to be drained (`removed`) before the
    /// renderer can drop them.
    pub fn has_pending_removals(&self) -> bool {
        !self.removed_pending.is_empty() || !self.removed.is_empty()
    }
    /// Keeps a visited chunk's summary, unless it is unchanged; still restores
    /// cached detail when the column's current fine tile lost it across a replan.
    pub(super) fn finish_observed(&mut self, key: (i32, i32), columns: ReducedColumns) {
        if let Some(count) = self.summarizing.get_mut(&key) {
            *count -= 1;
            if *count == 0 {
                self.summarizing.remove(&key);
            }
        }
        if let Some(saved) = self.saved.get(&key).cloned()
            && *saved == *columns.columns
        {
            let fine = TileKey {
                x: key.0,
                z: key.1,
                level: 0,
            };
            let fine_needs_detail = (self.plan.nodes.contains(&fine)
                || self.ready.contains_key(&fine))
                && (self.detail_masks.get(&fine) != Some(&[u64::MAX; 4])
                    || self
                        .ready
                        .get(&fine)
                        .is_none_or(|old| !Arc::ptr_eq(old, &saved) && **old != *saved));
            if fine_needs_detail {
                if let Some(reduced) = self.reduced.get(&key).cloned() {
                    self.apply_detail(key, &reduced);
                } else {
                    self.apply_fine(key, &saved);
                }
            }
            return;
        }
        if !self.saved.contains_key(&key) {
            let max_saved = horizon_threads::memory_budget::scaled(MAX_SAVED, MIN_SAVED);
            self.trim_saved(max_saved.saturating_sub(1));
            self.saved_order.push_back(key);
        }
        self.saved.insert(key, columns.columns.clone());
        if self.keeps_observed {
            self.resample_over(key);
        }
        self.finish_detail(key, columns, false);
    }
    /// Drops the oldest saved summaries until at most `keep` are left.
    pub(super) fn trim_saved(&mut self, keep: usize) {
        while self.saved.len() > keep {
            let Some(old) = self.saved_order.pop_front() else {
                break;
            };
            self.saved.remove(&old);
            self.reduced.remove(&old);
        }
    }
    /// The source keeps the chunk now: the tiles over it whose samples lack
    /// it are sampled again (`stale`), their old samples drawn meanwhile.
    pub(super) fn resample_over(&mut self, chunk: (i32, i32)) {
        for key in resampled_over(&self.ready, &self.pending, chunk) {
            self.mark_stale(key);
        }
        // Kept tiles with the chunk's hole: sampled again if the plan wants them.
        let (cx, cz) = chunk;
        self.kept.forget(|key, samples| {
            let size = key.size();
            let stride = size / CELLS as i32;
            let [ox, _, oz] = key.origin();
            if stride <= 16
                || !(ox..ox + size).contains(&(cx * 16))
                || !(oz..oz + size).contains(&(cz * 16))
            {
                return false;
            }
            let cell = ((cz * 16 - oz) / stride * CELLS as i32 + (cx * 16 - ox) / stride) as usize;
            cell < samples.len() && samples.is_empty_column(cell)
        });
    }
    /// A chunk's own columns as its level-0 tile; the same columns again
    /// (asked again after a `refresh`) mesh nothing.
    pub(super) fn apply_fine(&mut self, (cx, cz): (i32, i32), columns: &Arc<TileColumns>) {
        let fine = TileKey {
            x: cx,
            z: cz,
            level: 0,
        };
        if !self.plan.nodes.contains(&fine) && !self.ready.contains_key(&fine) {
            return;
        }
        self.detail_masks.insert(fine, [u64::MAX; 4]);
        if self.ready.get(&fine).is_some_and(|old| **old == **columns) {
            return;
        }
        let existed = self.ready.insert(fine, Arc::clone(columns)).is_some();
        self.sync_sample(fine);
        self.refresh_ready(fine, existed);
    }
    pub(super) fn apply_detail(&mut self, (cx, cz): (i32, i32), columns: &ReducedColumns) {
        self.counters.detail_chunks += 1;
        self.apply_fine((cx, cz), &columns.columns);
        let mut modified = Vec::new();
        // A single generated chunk cannot describe a larger cell's area
        // (strides over 16 blocks, levels over 4); level 0 was applied above.
        // At each level up to 4, only the tile holding the chunk overlaps it.
        for level in 1..=4u8 {
            let size = 16 << level;
            let key = TileKey {
                x: (cx * 16).div_euclid(size),
                z: (cz * 16).div_euclid(size),
                level,
            };
            let Some(samples) = self.ready.get_mut(&key) else {
                continue;
            };
            let [ox, _, oz] = key.origin();
            let stride = key.size() / 16;
            // What the far terrain thread should have ready next time.
            self.shared
                .detail_widths
                .fetch_or(1 << (stride.trailing_zeros() - 1), Ordering::Relaxed);
            let x0 = ((cx * 16 - ox + stride - 1).div_euclid(stride)).clamp(0, 16);
            let x1 = (((cx + 1) * 16 - ox + stride - 1).div_euclid(stride)).clamp(0, 16);
            let z0 = ((cz * 16 - oz + stride - 1).div_euclid(stride)).clamp(0, 16);
            let z1 = (((cz + 1) * 16 - oz + stride - 1).div_euclid(stride)).clamp(0, 16);
            if x0 == x1 || z0 == z1 {
                continue;
            }
            let mask = self.detail_masks.entry(key).or_default();
            let mut changed = 0usize;
            let mut sides = 0u8;
            let mut only_changed = 0usize;
            let mut same_len = true;
            for z in z0..z1 {
                for x in x0..x1 {
                    let index = (z * 16 + x) as usize;
                    let col_spans = columns.cell(
                        (ox + x * stride).rem_euclid(16) as usize,
                        (oz + z * stride).rem_euclid(16) as usize,
                        stride as usize,
                    );
                    if samples.surface(index).is_some()
                        || !samples.cell(index).eq(col_spans.clone())
                    {
                        changed += 1;
                        only_changed = index;
                        sides |= border_sides(index);
                        if samples.cell(index).count() != col_spans.count() {
                            same_len = false;
                        }
                    }
                    mask[index / 64] |= 1 << (index % 64);
                }
            }
            if changed > 0 {
                // Release `mesh_samples`'s handle when no mesh snapshot shares
                // its shard so unshared tiles can be patched in place;
                // `sync_sample` re-inserts the handle right after the loop.
                self.mesh_samples.release_if_unshared(key);
                let patched = if let Some(tile) = Arc::get_mut(samples) {
                    if changed == 1 {
                        let x = (only_changed % 16) as i32;
                        let z = (only_changed / 16) as i32;
                        let col_spans = columns.cell(
                            (ox + x * stride).rem_euclid(16) as usize,
                            (oz + z * stride).rem_euclid(16) as usize,
                            stride as usize,
                        );
                        tile.patch_cell_no_surface(only_changed, col_spans);
                        true
                    } else if same_len {
                        for z in z0..z1 {
                            for x in x0..x1 {
                                let index = (z * 16 + x) as usize;
                                let col_spans = columns.cell(
                                    (ox + x * stride).rem_euclid(16) as usize,
                                    (oz + z * stride).rem_euclid(16) as usize,
                                    stride as usize,
                                );
                                if tile.surface(index).is_some()
                                    || !tile.cell(index).eq(col_spans.clone())
                                {
                                    tile.patch_cell_no_surface(index, col_spans);
                                }
                            }
                        }
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !patched {
                    let updated = TileColumns::from_cells(CELLS * CELLS, |index| {
                        let x = (index % 16) as i32;
                        let z = (index / 16) as i32;
                        if (x0..x1).contains(&x) && (z0..z1).contains(&z) {
                            let col_spans = columns.cell(
                                (ox + x * stride).rem_euclid(16) as usize,
                                (oz + z * stride).rem_euclid(16) as usize,
                                stride as usize,
                            );
                            (col_spans, None)
                        } else {
                            (samples.cell(index), samples.surface(index))
                        }
                    });
                    if let Some(tile) = Arc::get_mut(samples) {
                        *tile = updated;
                    } else {
                        *samples = Arc::new(updated);
                    }
                }
                modified.push((key, sides));
            }
        }
        for (key, sides) in modified {
            self.sync_sample(key);
            self.mark_data_changed(key, sides);
        }
    }
    #[cfg(test)]
    pub(super) fn finish_sample(&mut self, key: TileKey, samples: Vec<Column>) {
        let tile = (samples.len() == CELLS * CELLS).then(|| TileColumns::from_columns(&samples));
        self.finish_tile(key, tile);
    }
    pub(super) fn finish_tile(&mut self, key: TileKey, tile: Option<TileColumns>) {
        self.pending.remove(&key);
        let Some(tile) = tile.filter(|t| t.len() == CELLS * CELLS) else {
            let now = std::time::Instant::now();
            if self.retry.len() > 4096 {
                self.retry.retain(|_, at| *at > now);
            }
            self.retry.insert(key, now + RETRY);
            self.restale.remove(&key);
            return;
        };
        self.retry.remove(&key);
        self.counters.tile_samples += 1;
        if self.plan.nodes.contains(&key) {
            let tile = match (self.ready.get(&key), self.detail_masks.get(&key)) {
                (Some(old), Some(mask)) if mask.iter().any(|&bits| bits != 0) => {
                    TileColumns::from_cells(CELLS * CELLS, |i| {
                        if mask[i / 64] & (1 << (i % 64)) != 0 {
                            (old.cell(i), old.surface(i))
                        } else {
                            (tile.cell(i), tile.surface(i))
                        }
                    })
                }
                _ => tile,
            };
            // Refreshed again meanwhile: sampled once more after this.
            if self.restale.remove(&key) {
                self.wanted_stale = true;
            } else {
                self.stale.remove(&key);
            }
            if self.ready.get(&key).is_some_and(|old| **old == tile) {
                return;
            }
            let existed = self.ready.insert(key, Arc::new(tile)).is_some();
            self.sync_sample(key);
            self.refresh_ready(key, existed);
        }
    }
    /// `arriving`: detail that was asked for, whose meshes may wait ([`REFINE_REMESH`]); an
    /// observed chunk's edits may not.
    pub(super) fn finish_detail(
        &mut self,
        key: (i32, i32),
        mut columns: ReducedColumns,
        arriving: bool,
    ) {
        if let Some(visited) = self.saved.get(&key).cloned()
            && !Arc::ptr_eq(&visited, &columns.columns)
        {
            if *visited != *columns.columns {
                // Keep the observation. request_detail reuses its reduction for coarse tiles.
                self.apply_fine(key, &visited);
                return;
            }
            // Equivalent content (e.g. `ServerTerrain` returning the same
            // observed chunk for a newly-ready coarse tile): share `visited`
            // so `reduced[key].columns` stays canonical and coarse bits update.
            columns.columns = visited;
        }
        self.marking_detail = arriving;
        self.apply_detail(key, &columns);
        self.marking_detail = false;
        if self.saved.contains_key(&key) {
            self.reduced.insert(key, Arc::new(columns));
        }
        // `apply_detail` marks every tile whose columns it replaced, and their
        // neighbours. Coarser tiles do not read visited columns (stride > 16),
        // so re-meshing every tile touching the chunk was pure waste.
    }
}
