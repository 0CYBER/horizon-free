//! Far meshes share the terrain arenas and passes, with their actual bounds
//! rather than the 16³ boxes used by the near-section residency walk.
use super::{Cull, Frustum, Renderer, SectionGpu, ShadowCull};
use crate::{
    fast_hash::{FxHashMap, FxHashSet},
    lod::{MAX_LEVEL, TileKey},
    mesher::SectionMesh,
};
use glam::{DVec3, Vec3};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

mod cells;
pub(super) use cells::Tiles;

/// Finished tile meshes not uploaded yet, the tiles they replace (removed
/// once every mesh is in) and the columns they leave out.
#[derive(Default)]
pub(super) struct Pending {
    meshes: FxHashMap<TileKey, SectionMesh>,
    /// The order they go up in: as handed over (`Lod::update`: finer tiles
    /// first, so no tile clipped around a finer one is drawn before it).
    order: VecDeque<TileKey>,
    removed: FxHashSet<TileKey>,
    cutout: Option<FxHashSet<(i32, i32)>>,
}

impl Pending {
    /// Takes in the next job, with the same result as applying both in
    /// turn: newer meshes replace waiting ones, tiles meshed again are not
    /// removed, and tiles removed now drop their waiting meshes.
    fn add(
        &mut self,
        meshes: Vec<(TileKey, SectionMesh)>,
        removed: Vec<TileKey>,
        cutout: Option<FxHashSet<(i32, i32)>>,
    ) {
        for (key, mesh) in meshes {
            self.removed.remove(&key);
            if self.meshes.insert(key, mesh).is_none() {
                self.order.push_back(key);
            }
        }
        for key in removed {
            self.meshes.remove(&key);
            self.removed.insert(key);
        }
        if cutout.is_some() {
            self.cutout = cutout;
        }
    }
}

/// Tracks resident tiles needing per-frame or end-of-batch work so calm frames
/// (`Renderer::upload_lods`) run in O(1) instead of scanning every resident tile.
#[derive(Default)]
pub(super) struct LodTracker {
    /// Resident tiles with `tile.dying.is_some()`.
    dying: FxHashSet<TileKey>,
    /// Resident tiles with `tile.previous.is_some()`.
    previous: FxHashSet<TileKey>,
    /// Resident tiles with `tile.shown.is_none()`.
    unshown: FxHashSet<TileKey>,
}

fn add_ancestors(above: &mut FxHashSet<TileKey>, mut key: TileKey, top: u8) {
    while key.level < top {
        key = key.parent();
        if !above.insert(key) {
            break;
        }
    }
}

fn ancestors_of<'a>(keys: impl IntoIterator<Item = &'a TileKey>) -> FxHashSet<TileKey> {
    let mut above = FxHashSet::default();
    for &key in keys {
        add_ancestors(&mut above, key, MAX_LEVEL);
    }
    above
}

/// All footprints covered by the outgoing tiles, including a parent only
/// once all four quadrants have coverage. A single departing child must
/// never make a zoom-out dither the other three quadrants over empty sky.
fn covered_tiles(tiles: impl IntoIterator<Item = TileKey>) -> FxHashSet<TileKey> {
    let mut covered = FxHashSet::default();
    let mut children = FxHashMap::<TileKey, u8>::default();
    for mut key in tiles {
        while covered.insert(key) && key.level < MAX_LEVEL {
            key = key.parent();
            let count = children.entry(key).or_default();
            *count += 1;
            if *count < 4 {
                break;
            }
        }
    }
    covered
}

fn covered_by(key: TileKey, set: &FxHashSet<TileKey>) -> bool {
    if set.contains(&key) {
        return true;
    }
    let mut ancestor = key;
    (key.level..MAX_LEVEL).any(|_| {
        ancestor = ancestor.parent();
        set.contains(&ancestor)
    })
}

/// Whether `key` equals, is an ancestor of, or descends from any tile in `set`
/// (where `above` holds every strict ancestor of every tile in `set`).
fn overlaps_set(key: TileKey, set: &FxHashSet<TileKey>, above: &FxHashSet<TileKey>) -> bool {
    above.contains(&key) || covered_by(key, set)
}

/// Chunk columns newly taken by near terrain in a pending batch, with a tight
/// block bounding box to reject non-overlapping far tiles in O(1).
#[derive(Default)]
struct TakenColumns {
    columns: Vec<(i32, i32)>,
    bounds: Option<[i32; 4]>,
}

impl TakenColumns {
    fn new(cutout: Option<&FxHashSet<(i32, i32)>>, current: &FxHashSet<(i32, i32)>) -> Self {
        let mut columns = Vec::new();
        let mut bounds: Option<[i32; 4]> = None;
        if let Some(cutout) = cutout {
            for &(cx, cz) in cutout {
                if !current.contains(&(cx, cz)) {
                    columns.push((cx, cz));
                    let x = cx * 16;
                    let z = cz * 16;
                    bounds = Some(match bounds {
                        None => [x, z, x, z],
                        Some([x0, z0, x1, z1]) => [x0.min(x), z0.min(z), x1.max(x), z1.max(z)],
                    });
                }
            }
        }
        Self { columns, bounds }
    }

    fn overlaps(
        &self,
        key: TileKey,
        cutout: Option<&FxHashSet<(i32, i32)>>,
        current: &FxHashSet<(i32, i32)>,
    ) -> bool {
        let Some([bx0, bz0, bx1, bz1]) = self.bounds else {
            return false;
        };
        let [x, _, z] = key.origin();
        let size = key.size();
        if bx1 < x || bx0 >= x + size || bz1 < z || bz0 >= z + size {
            return false;
        }
        if key.level == 0 {
            return cutout.is_some_and(|c| c.contains(&(key.x, key.z)))
                && !current.contains(&(key.x, key.z));
        }
        self.columns.iter().any(|&(cx, cz)| {
            (x..x + size).contains(&(cx * 16)) && (z..z + size).contains(&(cz * 16))
        })
    }
}

impl LodTracker {
    /// Whether removed or replaced tiles are still fading out before
    /// `upload_lods` drops them (`dying` or `previous`).
    pub(super) fn has_fading(&self) -> bool {
        !self.dying.is_empty() || !self.previous.is_empty()
    }

    /// Gives back the capacity a larger far view grew the sets to but the
    /// tiles that left no longer use (`Renderer::release_settled_memory`,
    /// #19332).
    pub(super) fn shrink_to_fit(&mut self) {
        self.dying.shrink_to_fit();
        self.previous.shrink_to_fit();
        self.unshown.shrink_to_fit();
    }

    pub(super) fn clear(&mut self) {
        self.dying.clear();
        self.previous.clear();
        self.unshown.clear();
    }

    fn remove(&mut self, key: &TileKey) {
        self.dying.remove(key);
        self.previous.remove(key);
        self.unshown.remove(key);
    }

    fn record_uploaded(&mut self, key: TileKey, shown: bool, has_previous: bool) {
        self.dying.remove(&key);
        if shown {
            self.unshown.remove(&key);
        } else {
            self.unshown.insert(key);
        }
        if has_previous {
            self.previous.insert(key);
        } else {
            self.previous.remove(&key);
        }
    }

    fn mark_dying(&mut self, key: TileKey) {
        self.dying.insert(key);
    }

    fn collect_faded<M>(&self, lods: &Tiles<M>, start: Instant) -> Vec<TileKey> {
        if self.dying.is_empty() {
            return Vec::new();
        }
        self.dying
            .iter()
            .copied()
            .filter(|key| {
                lods.get(key).is_some_and(|tile| {
                    tile.dying
                        .is_some_and(|d| start.saturating_duration_since(d) >= FADE)
                })
            })
            .collect()
    }

    fn expire_previous<M>(&mut self, lods: &mut Tiles<M>, start: Instant) -> Vec<M> {
        if self.previous.is_empty() {
            return Vec::new();
        }
        let mut expired = Vec::new();
        self.previous.retain(|key| {
            let Some(tile) = lods.get_mut(key) else {
                return false;
            };
            let Some(previous) = &tile.previous else {
                return false;
            };
            if previous
                .since
                .is_some_and(|since| start.saturating_duration_since(since) >= FADE)
            {
                expired.push(tile.previous.take().unwrap().mesh);
                return false;
            }
            true
        });
        expired
    }

    /// Completes a drained `Pending` batch using only the tracked sets and
    /// `removed`, skipping all full-map scans of `lods` and skipping
    /// `replaced`/`kept`/`above` construction whenever `removed` is empty.
    fn finish_batch<M>(
        &mut self,
        lods: &mut Tiles<M>,
        removed: FxHashSet<TileKey>,
        pending_cutout: Option<&FxHashSet<(i32, i32)>>,
        current_cutout: &FxHashSet<(i32, i32)>,
        start: Instant,
    ) {
        let unshown = std::mem::take(&mut self.unshown);
        let whole = start.checked_sub(FADE).unwrap_or(start);

        if !unshown.is_empty() {
            // A tile fades in over the ones it replaces. One over nothing
            // shows whole: its hidden chunks would open holes to the sky
            // or the sea bed (dark patches, as far terrain first loads).
            let replaced = covered_tiles(removed.iter().copied().filter(|key| {
                // Earlier removals can expire before this fade completes.
                // A tile cancelled before publication never covered its area.
                lods.get(key)
                    .is_some_and(|tile| tile.shown.is_some() && tile.dying.is_none())
            }));
            for &key in &unshown {
                if let Some(tile) = lods.get_mut(&key) {
                    // Keep a cancelled upload on its own retirement timer,
                    // without flashing it whole for the duration.
                    let fade = removed.contains(&key)
                        || (!replaced.is_empty() && covered_by(key, &replaced));
                    tile.shown = Some(if fade { start } else { whole });
                }
            }
        }

        for &key in &self.previous {
            if let Some(previous) = lods.get_mut(&key).and_then(|tile| tile.previous.as_mut()) {
                previous.since.get_or_insert(start);
            }
        }

        if !removed.is_empty() {
            let newly_dying: Vec<TileKey> = removed
                .into_iter()
                .filter(|key| lods.get(key).is_some_and(|tile| tile.dying.is_none()))
                .collect();
            if !newly_dying.is_empty() {
                // A removed tile no new tile overlaps, and no near chunk takes
                // a column of, leaves the plan (out of range): it fades out.
                // Over near chunks fading in it stays whole: two patterns
                // fading at once left holes between them.
                // Two tiles overlap when one is the other or its ancestor:
                // `kept` holds the new tiles and the near chunks' columns
                // (level 0), `above` their ancestors.
                let mut kept = unshown;
                let cut = pending_cutout.unwrap_or(current_cutout);
                kept.extend(cut.iter().map(|&(x, z)| TileKey { x, z, level: 0 }));
                let above = ancestors_of(&kept);
                for key in newly_dying {
                    let alone = !overlaps_set(key, &kept, &above);
                    if let Some(tile) = lods.get_mut(&key)
                        && tile.dying.is_none()
                    {
                        tile.dying = Some(start);
                        tile.alone = alone;
                        self.mark_dying(key);
                    }
                }
            }
        }
    }
}

/// Small, its meshes boxed: the visible cells' walk is memory bound.
#[cfg_attr(test, derive(Clone, Debug, PartialEq))]
pub(super) struct Tile<M = SectionGpu> {
    pub mesh: Box<M>,
    bounds: Bounds,
    /// When it began to fade in; none while the rest of its job uploads.
    shown: Option<Instant>,
    /// When its replacements began to fade in; it goes once they have.
    dying: Option<Instant>,
    /// Dying with nothing to replace it (out of range): it fades out.
    alone: bool,
    /// Its mesh before near chunks took some of its columns, drawn in its
    /// place until they have faded in (from the job's end, the instant), so
    /// no hole shows through them.
    previous: Option<Box<StandIn<M>>>,
    /// Its slot in occlusion culling's results (`cull::TILE`), kept while
    /// meshes of the same tile replace one another.
    pub cull_slot: u32,
}

#[cfg_attr(test, derive(Clone, Debug, PartialEq))]
struct StandIn<M> {
    mesh: M,
    bounds: Bounds,
    since: Option<Instant>,
}

/// How long a tile takes to fade in over the ones it replaces.
pub(super) const FADE: Duration = Duration::from_millis(600);

/// A tile or section fading in: 0 drawn whole, else 1 + `level` * 129 +
/// `shown`, `shown` 1 to 63 sixty-fourths of `FADE` (`fade_out_code`: 65 to
/// 128, fading out). Chunk by chunk (columns of its own grid, wider for
/// coarse tiles: 2^`level` blocks), each starting in turn over the first half
/// and fading over the second, as a fine ordered pattern fixed to the terrain
/// (terrain.wgsl's `faded`). It is drawn a hair toward the camera, the newest
/// most, over the solid tiles it replaces, which stay until it is whole
/// (`upload_lods`): no pixel fought over, no hole. None: nothing to draw yet.
pub(super) fn fade_code(shown: Option<Instant>, level: u8, now: Instant) -> Option<u32> {
    let faded = now.saturating_duration_since(shown?).as_secs_f32() / FADE.as_secs_f32();
    let shown = (faded * 64.0) as u32 + 1;
    Some(if shown >= 64 {
        0
    } else {
        1 + u32::from(level) * 129 + shown
    })
}
/// A section past the render distance that far terrain is coming in under:
/// whole, a fading-out code at its start (terrain.wgsl's `fade_depth` draws
/// leaving sections in front of far terrain).
pub(super) const HELD: u32 = 1 + 64;
/// `fade_code` for one leaving since `since`, chunk by chunk as it came, over
/// what stays behind it; once `FADE` has passed it draws nothing.
pub(super) fn fade_out_code(since: Instant, level: u8, now: Instant) -> u32 {
    let faded = now.saturating_duration_since(since).as_secs_f32() / FADE.as_secs_f32();
    1 + u32::from(level) * 129 + 64 + ((faded * 64.0) as u32 + 1).min(64)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Bounds {
    min: Vec3,
    max: Vec3,
}

impl Bounds {
    fn include(&mut self, other: Self) {
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
    }

    fn mesh(mesh: &SectionMesh) -> Option<Self> {
        let [min, max] = mesh.bounds?;
        Some(Self { min, max })
    }

    /// Whether the tile's box at the camera-relative `origin` meets the shadow camera's `cull`.
    fn shadow_hits(self, origin: Vec3, cull: &ShadowCull) -> bool {
        cull.intersects(origin + self.min, origin + self.max)
    }

    /// In view: the plan alone decides which tiles are in range (a circle),
    /// so a tile leaving it fades out (`upload_lods`). Cut here at the range,
    /// tiles popped out as the player moved, before the plan dropped them.
    #[inline]
    fn visible(self, origin: DVec3, frustum: &Frustum) -> Option<u64> {
        let min = origin + self.min.as_dvec3();
        let max = origin + self.max.as_dvec3();
        if !frustum.intersects(min.as_vec3(), max.as_vec3()) {
            return None;
        }
        Some(((min + max) * 0.5).length_squared().to_bits())
    }
}

/// Orders the far tiles' water draws `(distance, instance, ..)`, given nearest first (instances
/// ascending): back to front, replaced tiles' after all the others.
pub(super) fn water_order<A, B>(
    draws: &mut [(u64, usize, A, B)],
    replaced: impl Fn(usize) -> bool,
) {
    draws.reverse();
    if draws.iter().any(|&(_, instance, ..)| replaced(instance)) {
        draws.sort_by_key(|&(_, instance, ..)| replaced(instance));
    }
}

pub(super) struct Visible {
    pub key: TileKey,
    /// Its place in `Renderer::lods`, to read it again this frame.
    pub at: cells::At,
    pub distance: u64,
    pub origin: [f32; 3],
    pub fade: u32,
    /// This draw still covers a finer visible tile.
    pub backing: bool,
    /// Replaced, standing until its replacements are whole: its water goes
    /// after theirs (`Renderer::render`'s water tiers), so depth leaves it only
    /// where they have none yet.
    pub old: bool,
}

impl Visible {
    /// Whole tiles use an exact power-of-two UV step. Its mantissa can
    /// carry the backing level without changing UVs or starting a fade.
    /// Fading tiles already include the level in their dither code.
    pub(super) fn instance(&self) -> [f32; 4] {
        let step = 1.0 / crate::mesher::TILED_UV_STEPS;
        let w = if self.fade != 0 {
            -(self.fade as f32 + step)
        } else if self.backing {
            f32::from_bits(step.to_bits() | u32::from(self.key.level))
        } else {
            step
        };
        [self.origin[0], self.origin[1], self.origin[2], w]
    }
}

impl Tile {
    /// The mesh drawn this frame: the previous one while it stands in.
    pub fn drawn(&self) -> &SectionGpu {
        self.previous.as_deref().map_or(&self.mesh, |p| &p.mesh)
    }
    pub fn drawn_mut(&mut self) -> &mut SectionGpu {
        match self.previous.as_deref_mut() {
            Some(p) => &mut p.mesh,
            None => &mut self.mesh,
        }
    }
    /// The box occlusion culling tests (`cull::Cull`), around its origin: its
    /// mesh's bounds grown by a block, while that mesh is the one drawn
    /// whole (no stand-in, no fade). A fading tile's dither moves its depth
    /// toward the camera (terrain.wgsl's `fade_depth`), out of the box.
    pub fn cull_bounds(&self, fade: u32) -> Option<[[f32; 3]; 2]> {
        (fade == 0 && self.previous.is_none()).then(|| {
            [
                (self.bounds.min - 1.0).to_array(),
                (self.bounds.max + 1.0).to_array(),
            ]
        })
    }
    /// Whether either mesh it holds is in the compact layout: a stand-in drawn in its place can
    /// hide a compact replacement (`Renderer::follow_packed_layout`).
    pub fn holds_packed(&self) -> bool {
        self.mesh.packed || self.previous.as_ref().is_some_and(|p| p.mesh.packed)
    }
    /// Whether either mesh it holds uses 12-byte far records (`lod::packed::narrow`).
    pub fn holds_narrow(&self) -> bool {
        self.mesh.narrow || self.previous.as_ref().is_some_and(|p| p.mesh.narrow)
    }
    /// Both meshes it holds in the arena: its own and the stand-in, if any.
    pub fn meshes_mut(&mut self) -> impl Iterator<Item = &mut SectionGpu> {
        std::iter::once(&mut *self.mesh).chain(self.previous.as_deref_mut().map(|p| &mut p.mesh))
    }
}

impl<M> Tile<M> {
    /// A rapid reversal can request the tile again while it is retiring.
    /// Keep its publication time even then. Otherwise it disappears until
    /// every other upload in the new batch finishes.
    fn remesh(
        self,
        keep: bool,
        release: impl FnOnce(M),
    ) -> (Option<Instant>, Option<Box<StandIn<M>>>) {
        let previous = match self.previous {
            None if keep => Some(Box::new(StandIn {
                mesh: *self.mesh,
                bounds: self.bounds,
                since: None,
            })),
            mut previous => {
                release(*self.mesh);
                // When this batch also needs the stand-in, start its fade
                // at this batch's end. The old timer could expire mid-upload.
                if keep && let Some(old) = &mut previous {
                    old.since = None;
                }
                previous
            }
        };
        (self.shown, previous)
    }

    /// A near chunk or finer tile can clip away just the visible part of
    /// the next mesh. Cull and sort the mesh we actually draw until release.
    #[inline]
    fn drawn_bounds(&self) -> Bounds {
        self.previous.as_deref().map_or(self.bounds, |p| p.bounds)
    }

    #[inline]
    fn visible(
        &self,
        key: TileKey,
        camera: DVec3,
        frustum: &Frustum,
        now: Instant,
        whole: Option<Instant>,
    ) -> Option<Visible> {
        if self.shown.is_none() && (!self.alone || self.dying.is_none()) {
            return None;
        }
        let origin = DVec3::from(key.origin().map(f64::from)) - camera;
        let distance = self.drawn_bounds().visible(origin, frustum)?;
        let fade = match self.dying {
            Some(since) if self.alone => fade_out_code(since, key.level, now),
            // Past FADE the code is always zero. Compare against one
            // cutoff per frame instead of converting every age to seconds.
            _ if self.shown <= whole => 0,
            _ => fade_code(self.shown, key.level, now)?,
        };
        Some(Visible {
            key,
            at: Default::default(),
            distance,
            origin: origin.as_vec3().to_array(),
            fade,
            backing: false,
            old: self.dying.is_some() || self.previous.is_some(),
        })
    }

    /// The tile as a solid shadow caster within the shadow camera's box, with
    /// the same camera-relative origin and drawable state as `visible`.
    pub fn shadow_caster(
        &self,
        key: TileKey,
        camera: DVec3,
        cull: &ShadowCull,
        now: Instant,
    ) -> Option<Visible> {
        let fade = match self.dying {
            Some(since) if self.alone => fade_out_code(since, key.level, now),
            _ => fade_code(self.shown, key.level, now)?,
        };
        let origin = DVec3::from(key.origin().map(f64::from)) - camera;
        if !self.drawn_bounds().shadow_hits(origin.as_vec3(), cull) {
            return None;
        }
        Some(Visible {
            key,
            at: Default::default(),
            distance: 0,
            origin: origin.as_vec3().to_array(),
            fade,
            backing: false,
            old: self.dying.is_some() || self.previous.is_some(),
        })
    }
}

impl Renderer {
    /// A tile meshed again (finer detail) takes its place at once, but for
    /// one meshed around near chunks or finer tiles that are new (`keep`):
    /// its old mesh stands in while they fade in. A new one waits for the rest of its job
    /// (`upload_lods`), then fades in.
    pub fn upload_lod(&mut self, key: TileKey, mesh: &SectionMesh, keep: bool) {
        if let Some(copies) = &mut self.capture_copies {
            copies.tile(key, mesh);
        }
        let old_slot = self.lods.get(&key).map(|tile| tile.cull_slot);
        let (shown, previous) = match self.lods.remove(&key) {
            Some(old) => old.remesh(keep, |mesh| self.release_mesh(mesh)),
            None => (None, None),
        };
        match Bounds::mesh(mesh).zip(self.upload_mesh(mesh, crate::mesher::TILED_UV_STEPS as u16)) {
            Some((bounds, mesh)) => {
                let cull_slot = old_slot.unwrap_or_else(|| {
                    self.lod_cull_free.pop().unwrap_or_else(|| {
                        self.lod_cull_next += 1;
                        self.lod_cull_next - 1
                    })
                });
                self.lod_tracker
                    .record_uploaded(key, shown.is_some(), previous.is_some());
                self.lods.insert(
                    key,
                    Tile {
                        mesh: Box::new(mesh),
                        bounds,
                        shown,
                        dying: None,
                        alone: false,
                        previous,
                        cull_slot,
                    },
                );
            }
            None => {
                self.lod_tracker.remove(&key);
                if let Some(previous) = previous {
                    self.release_mesh(previous.mesh);
                }
                self.lod_cull_free.extend(old_slot);
            }
        }
    }

    fn release_tile(&mut self, tile: Tile) {
        self.release_mesh(*tile.mesh);
        if let Some(previous) = tile.previous {
            self.release_mesh(previous.mesh);
        }
    }

    pub fn remove_lod(&mut self, key: TileKey) {
        if let Some(copies) = &mut self.capture_copies {
            copies.forget_tile(key);
        }
        self.lod_tracker.remove(&key);
        if let Some(tile) = self.lods.remove(&key) {
            self.lod_cull_free.push(tile.cull_slot);
            self.release_tile(tile);
        }
    }

    pub fn clear_lods(&mut self) {
        if let Some(copies) = &mut self.capture_copies {
            copies.clear_tiles();
        }
        self.lod_pending = None;
        self.lod_tracker.clear();
        for tile in std::mem::take(&mut self.lods).into_tiles() {
            self.release_tile(tile);
        }
        self.lod_cull_free.clear();
        self.lod_cull_next = 0;
        self.set_lod_cutout(Default::default());
        // No far terrain left to fade out over. Drained after `set_lod_cutout`, which
        // moves the sections far terrain still held (`lod_retiring`) onto this list:
        // `release_left` runs only from `upload_lods`, and the game stops calling that
        // once far terrain is off, so a section left here would draw its unloaded
        // column past the render distance for the rest of the renderer's life.
        for (key, since) in std::mem::take(&mut self.lod_leaving) {
            if self
                .sections
                .find(key)
                .is_some_and(|s| s.leaving == Some(since))
            {
                self.release_section(key);
            }
        }
    }

    /// Queues a finished mesh job (`Lod::update`, `Lod::removed`,
    /// `Lod::take_cutout`) for `upload_lods`, joining one still uploading
    /// (`Pending::add`).
    pub fn queue_lods(
        &mut self,
        meshes: Vec<(TileKey, SectionMesh)>,
        removed: Vec<TileKey>,
        cutout: Option<FxHashSet<(i32, i32)>>,
    ) {
        if meshes.is_empty() && removed.is_empty() && cutout.is_none() {
            return;
        }
        self.lod_pending
            .get_or_insert_default()
            .add(meshes, removed, cutout);
    }

    /// Whether queued tile meshes (and the removals joining them) are still
    /// waiting for `upload_lods`, or removed/replaced tiles or retiring
    /// sections are still fading out before they are dropped: a settled
    /// memory release should wait for them too.
    pub fn lod_batch_pending(&self) -> bool {
        self.lod_pending.is_some() || self.lod_tracker.has_fading() || !self.lod_leaving.is_empty()
    }

    /// Uploads queued tile meshes for about `budget` (at least one), then,
    /// once all are in, fades them in over the tiles they replace.
    pub fn upload_lods(&mut self, budget: Duration) {
        let start = Instant::now();
        if self.lod_pending.is_some() {
            // Far tiles fill the arenas too: large translucent pages wait for them.
            self.shrink_gate.wait(start, super::SHRINK_SETTLE);
        }
        self.release_left(start);
        for key in self.lod_tracker.collect_faded(&self.lods, start) {
            self.remove_lod(key);
        }
        for previous in self.lod_tracker.expire_previous(&mut self.lods, start) {
            self.release_mesh(previous);
        }
        let Some(pending) = self.lod_pending.as_ref() else {
            return;
        };
        // The columns near chunks take in this job, and the tiles holding the
        // job's new finer ones: a tile meshed again around them keeps its
        // old mesh until they are in, so no hole shows through them.
        let (around_new, taken) = if pending.meshes.is_empty() {
            (FxHashSet::default(), TakenColumns::default())
        } else {
            let new = pending
                .meshes
                .keys()
                .filter(|key| self.lods.get(key).is_none())
                .chain(self.lod_tracker.unshown.iter());
            let around_new = ancestors_of(new);
            let taken = TakenColumns::new(pending.cutout.as_ref(), &self.lod_cutout);
            (around_new, taken)
        };
        while let Some(pending) = &mut self.lod_pending {
            // Keys meshed again keep their place; removed ones are skipped.
            let next = std::iter::from_fn(|| pending.order.pop_front())
                .find(|key| pending.meshes.contains_key(key));
            let Some(key) = next else {
                let pending = self.lod_pending.take().expect("pending tiles");
                self.lod_tracker.finish_batch(
                    &mut self.lods,
                    pending.removed,
                    pending.cutout.as_ref(),
                    &self.lod_cutout,
                    start,
                );
                if let Some(cutout) = pending.cutout {
                    self.set_lod_cutout(cutout);
                }
                return;
            };
            let mesh = pending.meshes.remove(&key).expect("pending tile");
            let keep = mesh.keep
                || around_new.contains(&key)
                || taken.overlaps(key, pending.cutout.as_ref(), &self.lod_cutout);
            self.upload_lod(key, &mesh, keep);
            if start.elapsed() >= budget {
                return;
            }
        }
    }

    /// The tiles drawn for good, not fading out (`render-capture`).
    pub(super) fn standing_lods(&self) -> FxHashSet<TileKey> {
        self.lods
            .iter()
            .filter(|(_, tile)| tile.dying.is_none())
            .map(|(&key, _)| key)
            .collect()
    }

    /// The chunk columns the resident tiles now leave out (`Lod::take_cutout`).
    /// Removed sections they no longer leave out are released.
    pub fn set_lod_cutout(&mut self, cutout: crate::fast_hash::FxHashSet<(i32, i32)>) {
        self.lod_cutout = cutout;
        let released: Vec<_> = self
            .lod_retiring
            .iter()
            .copied()
            .filter(|key| !self.lod_cutout.contains(&(key.0, key.2)))
            .collect();
        for key in released {
            self.lod_retiring.remove(&key);
            self.leave_section(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesher::TerrainVertex;

    /// Far water blends back to front, and a replaced tile's after every current one's.
    #[test]
    fn far_water_goes_back_to_front_with_replaced_tiles_last() {
        let order = |replaced: &[usize]| {
            let mut draws = [
                (10, 4, (), ()),
                (20, 5, (), ()),
                (20, 6, (), ()),
                (30, 7, (), ()),
            ];
            water_order(&mut draws, |instance| replaced.contains(&instance));
            draws.map(|(_, instance, ..)| instance)
        };
        assert_eq!(order(&[]), [7, 6, 5, 4]);
        assert_eq!(order(&[7, 5]), [6, 4, 7, 5]);
    }

    #[test]
    fn tiles_fade_in_on_their_own_grid() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        // terrain.wgsl's `faded` reads the level and sixty-fourths back.
        let decode = |code: u32| ((code - 1) / 129, (code - 1) % 129);
        assert_eq!(fade_code(None, 0, at(0)), None, "waits for its job");
        assert_eq!(fade_code(Some(start), 3, at(0)).map(decode), Some((3, 1)));
        let mut last = 0;
        for ms in [0, 100, 300, 500, 590] {
            let (level, shown) = decode(fade_code(Some(start), 10, at(ms)).unwrap());
            assert_eq!(level, 10);
            assert!(shown > last && shown < 64, "{shown} at {ms} ms");
            last = shown;
        }
        assert_eq!(fade_code(Some(start), 10, at(600)), Some(0), "whole");
        // Fading out: 65 to 128, then nothing drawn (128) until released.
        let mut last = 64;
        for ms in [0, 100, 300, 500, 590] {
            let (level, out) = decode(fade_out_code(start, 3, at(ms)));
            assert_eq!(level, 3);
            assert!(out > last && out < 128, "{out} at {ms} ms");
            last = out;
        }
        assert_eq!(decode(fade_out_code(start, 3, at(700))), (3, 128));
        // A section's largest code keeps its UV step exact (terrain_uv).
        let w = 129.0f32 + 1.0 / 32768.0;
        assert_eq!(w.fract(), 1.0 / 32768.0);
    }

    #[test]
    fn joined_jobs_apply_as_if_in_turn() {
        let key = |x| TileKey { x, z: 0, level: 0 };
        let mut pending = Pending::default();
        // The first job meshes 1 and 2 and retires 3 and 4.
        pending.add(
            vec![
                (key(1), SectionMesh::default()),
                (key(2), SectionMesh::default()),
            ],
            vec![key(3), key(4)],
            Some([(0, 0)].into_iter().collect()),
        );
        // The second meshes 3 again and retires 2.
        pending.add(vec![(key(3), SectionMesh::default())], vec![key(2)], None);
        let mut meshes: Vec<_> = pending.meshes.keys().map(|k| k.x).collect();
        meshes.sort_unstable();
        let mut removed: Vec<_> = pending.removed.iter().map(|k| k.x).collect();
        removed.sort_unstable();
        assert_eq!((meshes, removed), (vec![1, 3], vec![2, 4]));
        assert!(pending.cutout.as_ref().is_some_and(|c| c.contains(&(0, 0))));
        // They go up in the order handed over, each once.
        pending.add(vec![(key(1), SectionMesh::default())], vec![], None);
        let order: Vec<_> = pending
            .order
            .iter()
            .filter(|k| pending.meshes.contains_key(k))
            .map(|k| k.x)
            .collect();
        assert_eq!(order, [1, 3]);
    }

    #[test]
    fn large_tile_bounds_include_water_and_do_not_cull_by_origin() {
        let vertex = |pos| TerrainVertex::tiled(pos, [0.0; 2], 0, 0, 0);
        let mesh = SectionMesh {
            solid: vec![vertex([0.0, -64.0, 0.0]), vertex([1024.0, 100.0, 1024.0])],
            translucent: vec![vertex([512.0, 120.0, 512.0])],
            bounds: Some([Vec3::new(0.0, -64.0, 0.0), Vec3::new(1024.0, 120.0, 1024.0)]),
            ..Default::default()
        };
        let bounds = Bounds::mesh(&mesh).unwrap();
        assert_eq!(bounds.min, Vec3::new(0.0, -64.0, 0.0));
        assert_eq!(bounds.max, Vec3::new(1024.0, 120.0, 1024.0));
        let view = Frustum::new(super::super::frustum(
            super::super::world_projection(70.0, 16.0 / 9.0, 8192.0)
                * crate::camera::view_matrix(0.0, 0.0),
        ));
        // The tile origin is far behind, but its far edge reaches the camera.
        // Negative world origins therefore remain visible.
        assert!(
            bounds
                .visible(DVec3::new(-1000.0, -80.0, -512.0), &view)
                .is_some()
        );
        // Wholly behind the camera: out of view.
        assert!(
            bounds
                .visible(DVec3::new(-512.0, -80.0, -2000.0), &view)
                .is_none()
        );
        assert!(Bounds::mesh(&SectionMesh::default()).is_none());
    }

    #[test]
    fn shadow_casters_stay_within_the_shadow_map_box() {
        use super::super::external::{ShadowView, shadow_box};
        use super::super::pack_uniforms::shadow_culling_at;

        let shadow = horizon_shaders::Shadow {
            distance: 128.0,
            ..horizon_shaders::Shadow::default()
        };
        let camera = DVec3::ZERO;
        let view = ShadowView {
            cull: shadow_culling_at(Vec3::Y, camera, &shadow),
            light: Vec3::Y,
            distance: None,
            unculled: None,
            every_face: false,
            view_casters: false,
            depth_planes: true,
        };
        let cull = ShadowCull {
            light: shadow_box(&view),
            casters: None,
            reach: None,
        };
        let bounds = Bounds {
            min: Vec3::new(0.0, 0.0, 0.0),
            max: Vec3::new(16.0, 16.0, 16.0),
        };
        // A tile inside the ±128 map around the camera casts.
        assert!(bounds.shadow_hits(Vec3::new(40.0, -8.0, -40.0), &cull));
        // A tile whose box straddles the map's edge at x = 128 still meets it.
        assert!(bounds.shadow_hits(Vec3::new(120.0, -8.0, 0.0), &cull));
        // A tile wholly past the map's edge casts nothing.
        assert!(!bounds.shadow_hits(Vec3::new(140.0, -8.0, 0.0), &cull));
        // The pack's shadowDistanceRenderMul reach trims casters further.
        let near = ShadowCull {
            light: shadow_box(&view),
            casters: None,
            reach: Some(64.0),
        };
        assert!(bounds.shadow_hits(Vec3::new(40.0, -8.0, 0.0), &near));
        assert!(!bounds.shadow_hits(Vec3::new(80.0, -8.0, 0.0), &near));
    }

    type MockTile = Tile<u32>;

    fn whole_tile(id: u32, shown: Option<Instant>) -> MockTile {
        Tile {
            mesh: Box::new(id),
            bounds: Bounds {
                min: Vec3::ZERO,
                max: Vec3::splat(16.0),
            },
            shown,
            dying: None,
            alone: false,
            previous: None,
            cull_slot: id,
        }
    }

    /// The settled release (`Renderer::release_settled_memory`, #19332): tiles
    /// that left give their maps' room back, tiles that stay stay findable.
    #[test]
    fn shrink_gives_back_the_capacity_tiles_that_left_grew() {
        let start = Instant::now();
        let mut lods = Tiles::default();
        for i in 0..2000u32 {
            lods.insert(
                TileKey {
                    x: i as i32,
                    z: 0,
                    level: 0,
                },
                whole_tile(i, Some(start)),
            );
            lods.insert(
                TileKey {
                    x: i as i32,
                    z: 0,
                    level: 4,
                },
                whole_tile(i, Some(start)),
            );
        }
        for i in 1..2000i32 {
            lods.remove(&TileKey {
                x: i,
                z: 0,
                level: 0,
            });
            lods.remove(&TileKey {
                x: i,
                z: 0,
                level: 4,
            });
        }
        let cleared = lods.heap_bytes();
        lods.shrink_to_fit();
        let shrunk = lods.heap_bytes();
        assert!(
            shrunk * 4 < cleared,
            "removing tiles keeps the maps' capacity ({cleared}), shrinking gives it back ({shrunk})"
        );
        assert!(
            lods.get(&TileKey {
                x: 0,
                z: 0,
                level: 0
            })
            .is_some()
        );
        assert!(
            lods.get(&TileKey {
                x: 0,
                z: 0,
                level: 4
            })
            .is_some()
        );
        assert!(
            lods.get(&TileKey {
                x: 1,
                z: 0,
                level: 0
            })
            .is_none()
        );
    }

    #[test]
    fn tracker_shrink_gives_back_the_capacity_tiles_that_left_grew() {
        let mut tracker = LodTracker::default();
        for i in 0..1000i32 {
            tracker.mark_dying(TileKey {
                x: i,
                z: 0,
                level: 0,
            });
        }
        for i in 1..1000i32 {
            tracker.remove(&TileKey {
                x: i,
                z: 0,
                level: 0,
            });
        }
        let peak = tracker.dying.capacity();
        tracker.shrink_to_fit();
        assert!(
            tracker.dying.capacity() < peak,
            "removing tiles keeps the sets' capacity ({peak}), shrinking gives it back"
        );
        assert_eq!(tracker.dying.len(), 1, "the tile that stayed stays tracked");
    }

    #[test]
    fn an_early_child_orders_only_its_backing_tiles_until_retirement() {
        let mut tiles = Tiles::default();
        let now = Instant::now() + FADE;
        let view = Frustum::boxed(Vec3::splat(-128.), Vec3::splat(128.));
        let child = TileKey {
            x: -1,
            z: 0,
            level: 0,
        };
        let parent = child.parent();
        let outer = parent.parent();
        let neighbor = TileKey { x: 0, ..parent };
        let whole = Some(now - FADE);
        for (id, key) in [parent, outer, neighbor].into_iter().enumerate() {
            tiles.insert(key, whole_tile(id as u32, whole));
        }
        tiles.insert(child, whole_tile(3, None));
        let draw = |tiles: &mut Tiles<u32>, time| {
            let mut visible = Vec::new();
            tiles.visible(DVec3::ZERO, &view, time, &mut visible);
            visible
                .iter()
                .map(|v| (v.key, v.instance()[3]))
                .collect::<FxHashMap<_, _>>()
        };
        let step = 1.0 / crate::mesher::TILED_UV_STEPS;
        let before = draw(&mut tiles, now);
        assert!(!before.contains_key(&child));
        assert_eq!(before[&parent], step);
        // A newly published child over an unclipped, still-live parent.
        tiles.get_mut(&child).unwrap().shown = whole;
        let during = draw(&mut tiles, now);
        assert_eq!(during[&child], step);
        assert_eq!(during[&neighbor], step);
        assert!(step < during[&parent] && during[&parent] < during[&outer]);
        for key in [parent, outer] {
            assert_eq!(during[&key].to_bits() & 0xff80_0000, step.to_bits());
        }
        // The fade can already report whole while the outgoing tile is
        // still drawn. Keep the ordering through that last frame.
        tiles.get_mut(&parent).unwrap().dying = Some(now);
        tiles.get_mut(&child).unwrap().shown = Some(now);
        assert_eq!(
            draw(&mut tiles, now + FADE - Duration::from_millis(1)),
            during
        );
        tiles.remove(&child);
        assert_eq!(draw(&mut tiles, now + FADE)[&parent], step);
    }

    #[test]
    fn cell_walk_matches_individual_mesh_tests_through_replacement_and_removal() {
        let start = Instant::now();
        let now = start + Duration::from_millis(150);
        let mut lods = Tiles::default();
        let key = |x, level| TileKey { x, z: -1, level };
        let edge = key(-1, 0);
        let mut tile = whole_tile(1, Some(start));
        // A stand-in can be wider than its replacement. The replacement
        // extends past the nominal cell too; both share the tile's origin.
        tile.bounds.max = Vec3::new(32.0, 96.0, 24.0);
        tile.previous = Some(Box::new(StandIn {
            mesh: 2,
            bounds: Bounds {
                min: Vec3::splat(-80.0),
                max: Vec3::splat(192.0),
            },
            since: Some(start),
        }));
        lods.insert(edge, tile);
        lods.insert(key(-8, 0), whole_tile(3, Some(start)));
        lods.insert(key(-2, 1), whole_tile(4, None));
        let mut leaving = whole_tile(5, Some(start));
        leaving.alone = true;
        leaving.dying = Some(start);
        lods.insert(key(-9, 0), leaving);
        lods.insert(key(-10, 0), whole_tile(6, Some(start)));
        lods.insert(key(1, 3), whole_tile(7, Some(start)));

        let check = |lods: &mut Tiles<u32>, camera: DVec3, view: Frustum| {
            let mut actual = Vec::new();
            lods.visible(camera, &view, now, &mut actual);
            let mut expected = Vec::new();
            for (&k, tile) in lods.iter() {
                let origin = DVec3::from(k.origin().map(f64::from)) - camera;
                let drawn = match &tile.previous {
                    Some(old) => old.bounds,
                    None => tile.bounds,
                };
                let Some(distance) = drawn.visible(origin, &view) else {
                    continue;
                };
                let fade = match tile.dying {
                    Some(since) if tile.alone => fade_out_code(since, k.level, now),
                    _ => match fade_code(tile.shown, k.level, now) {
                        Some(code) => code,
                        None => continue,
                    },
                };
                expected.push((
                    distance,
                    k,
                    origin.as_vec3().to_array(),
                    fade,
                    tile.previous.is_some() || tile.dying.is_some(),
                ));
            }
            expected.sort_unstable_by_key(|&(d, k, ..)| (d, k));
            actual.sort_unstable_by_key(|v| (v.distance, v.key));
            let got: Vec<_> = actual
                .iter()
                .map(|v| (v.distance, v.key, v.origin, v.fade, v.old))
                .collect();
            assert_eq!(got, expected);
            for v in &actual {
                assert!(std::ptr::eq(lods.listed(v), lods.get(&v.key).unwrap()));
            }
            actual.into_iter().map(|v| v.key).collect::<Vec<_>>()
        };
        // Exactly touching the replacement, then only the stand-in.
        let slice = |x| Frustum::boxed(Vec3::new(x, 90.0, 0.0), Vec3::new(x + 1.0, 92.0, 1.0));
        assert_eq!(check(&mut lods, DVec3::ZERO, slice(16.0)), [edge]);
        assert_eq!(check(&mut lods, DVec3::ZERO, slice(17.0)), [edge]);
        let view = Frustum::boxed(Vec3::splat(-100.0), Vec3::splat(100.0));
        for x in [-260.0, -128.25, 0.5, 147.0] {
            check(&mut lods, DVec3::new(x, 0.0, -64.0), view);
        }
        let mut tracker = LodTracker::default();
        tracker.record_uploaded(edge, true, true);
        assert!(tracker.expire_previous(&mut lods, now).is_empty());
        assert_eq!(check(&mut lods, DVec3::ZERO, slice(17.0)), [edge]);
        assert_eq!(tracker.expire_previous(&mut lods, start + FADE), [2]);
        assert!(check(&mut lods, DVec3::ZERO, slice(17.0)).is_empty());
        assert_eq!(check(&mut lods, DVec3::ZERO, slice(16.0)), [edge]);
        lods.remove(&edge);
        assert!(check(&mut lods, DVec3::ZERO, slice(16.0)).is_empty());
    }

    fn snapshot(lods: &Tiles<u32>) -> FxHashMap<TileKey, MockTile> {
        lods.iter().map(|(&k, t)| (k, t.clone())).collect()
    }

    fn reference_finish_batch(
        lods: &mut FxHashMap<TileKey, MockTile>,
        removed: &FxHashSet<TileKey>,
        pending_cutout: Option<&FxHashSet<(i32, i32)>>,
        current_cutout: &FxHashSet<(i32, i32)>,
        start: Instant,
    ) {
        let replaced: Vec<_> = removed
            .iter()
            .copied()
            .filter(|key| {
                lods.get(key)
                    .is_some_and(|tile| tile.shown.is_some() && tile.dying.is_none())
            })
            .collect();
        // Check every chunk in these small fixtures independently of the
        // renderer's four-child aggregation.
        let covered = |key: TileKey| {
            let [x, _, z] = key.origin();
            (x..x + key.size()).step_by(16).all(|cx| {
                (z..z + key.size()).step_by(16).all(|cz| {
                    replaced.iter().any(|tile| {
                        cx.div_euclid(tile.size()) == tile.x && cz.div_euclid(tile.size()) == tile.z
                    })
                })
            })
        };
        let mut kept: FxHashSet<TileKey> = lods
            .iter()
            .filter(|(_, tile)| tile.shown.is_none())
            .map(|(&key, _)| key)
            .collect();
        let cut = pending_cutout.unwrap_or(current_cutout);
        kept.extend(cut.iter().map(|&(x, z)| TileKey { x, z, level: 0 }));
        let above = ancestors_of(&kept);
        let whole = start.checked_sub(FADE).unwrap_or(start);
        for (&key, tile) in lods.iter_mut() {
            if tile.shown.is_none() {
                tile.shown = Some(if removed.contains(&key) || covered(key) {
                    start
                } else {
                    whole
                });
            }
            if let Some(previous) = &mut tile.previous {
                previous.since.get_or_insert(start);
            }
        }
        for &key in removed {
            let alone = !overlaps_set(key, &kept, &above);
            if let Some(tile) = lods.get_mut(&key)
                && tile.dying.is_none()
            {
                tile.dying = Some(start);
                tile.alone = alone;
            }
        }
    }

    fn assert_tracker_matches(tracker: &LodTracker, lods: &Tiles<u32>) {
        let dying: FxHashSet<_> = lods
            .iter()
            .filter(|(_, t)| t.dying.is_some())
            .map(|(&k, _)| k)
            .collect();
        let previous: FxHashSet<_> = lods
            .iter()
            .filter(|(_, t)| t.previous.is_some())
            .map(|(&k, _)| k)
            .collect();
        let unshown: FxHashSet<_> = lods
            .iter()
            .filter(|(_, t)| t.shown.is_none())
            .map(|(&k, _)| k)
            .collect();
        assert_eq!(tracker.dying, dying);
        assert_eq!(tracker.previous, previous);
        assert_eq!(tracker.unshown, unshown);
    }

    #[test]
    fn tracker_calm_frame_is_o1_and_expires_only_tracked_fades() {
        let base = Instant::now();
        let whole = base.checked_sub(FADE).unwrap_or(base);
        let mut lods = Tiles::default();
        let mut tracker = LodTracker::default();
        for x in 0..50 {
            for z in 0..50 {
                let key = TileKey { x, z, level: 0 };
                lods.insert(key, whole_tile(0, Some(whole)));
                tracker.record_uploaded(key, true, false);
            }
        }
        assert!(tracker.dying.is_empty());
        assert!(tracker.previous.is_empty());
        assert!(tracker.unshown.is_empty());
        assert_tracker_matches(&tracker, &lods);

        // Calm frame: empty tracking sets return immediately with no allocations.
        let faded = tracker.collect_faded(&lods, base);
        assert!(faded.is_empty());
        assert_eq!(faded.capacity(), 0);
        let expired = tracker.expire_previous(&mut lods, base);
        assert!(expired.is_empty());
        assert_eq!(expired.capacity(), 0);

        // Mark one tile dying and another holding a stand-in previous mesh.
        let dying_key = TileKey {
            x: 3,
            z: 4,
            level: 0,
        };
        let standin_key = TileKey {
            x: 7,
            z: 8,
            level: 0,
        };
        let dying = lods.get_mut(&dying_key).unwrap();
        dying.dying = Some(base);
        dying.alone = true;
        tracker.mark_dying(dying_key);
        let standin = lods.get_mut(&standin_key).unwrap();
        standin.previous = Some(Box::new(StandIn {
            mesh: 42,
            bounds: standin.bounds,
            since: Some(base),
        }));
        tracker.record_uploaded(standin_key, true, true);
        assert_tracker_matches(&tracker, &lods);

        // Before FADE elapses, neither expires.
        let before = base + FADE - Duration::from_millis(1);
        assert!(tracker.collect_faded(&lods, before).is_empty());
        let still = tracker.expire_previous(&mut lods, before);
        assert!(still.is_empty());
        assert_tracker_matches(&tracker, &lods);

        // At FADE, both expire and tracker returns to empty calm state.
        let after = base + FADE;
        let faded = tracker.collect_faded(&lods, after);
        assert_eq!(faded, vec![dying_key]);
        for key in faded {
            lods.remove(&key);
            tracker.remove(&key);
        }
        let released = tracker.expire_previous(&mut lods, after);
        assert_eq!(released, vec![42]);
        assert!(tracker.dying.is_empty());
        assert!(tracker.previous.is_empty());
        assert!(tracker.unshown.is_empty());
        assert_tracker_matches(&tracker, &lods);
    }

    #[test]
    fn reversing_a_retirement_keeps_the_tile_visible_during_uploads() {
        let key = TileKey {
            x: 0,
            z: 0,
            level: 1,
        };
        let now = Instant::now() + FADE;
        let view = Frustum::boxed(Vec3::splat(-64.), Vec3::splat(64.));
        for keep in [false, true] {
            let mut lods = Tiles::default();
            let mut tracker = LodTracker::default();
            lods.insert(key, whole_tile(1, Some(now - FADE)));
            tracker.finish_batch(
                &mut lods,
                [key].into_iter().collect(),
                None,
                &FxHashSet::default(),
                now,
            );
            assert!(lods[&key].dying.is_some());
            let mut released = Vec::new();
            let old = lods.remove(&key).unwrap();
            let (shown, previous) = old.remesh(keep, |mesh| released.push(mesh));
            tracker.record_uploaded(key, shown.is_some(), previous.is_some());
            lods.insert(
                key,
                Tile {
                    previous,
                    ..whole_tile(2, shown)
                },
            );
            let mut drawn = Vec::new();
            assert!(!tracker.waiting_for_batch(&lods));
            lods.visible(DVec3::ZERO, &view, now + FADE / 2, &mut drawn);
            assert_eq!(drawn.len(), 1);
            assert_eq!(*lods.listed(&drawn[0]).mesh, 2);
            assert_eq!(drawn[0].fade, 0);
            assert_eq!(drawn[0].old, keep);
            assert_tracker_matches(&tracker, &lods);
            tracker.finish_batch(
                &mut lods,
                FxHashSet::default(),
                None,
                &FxHashSet::default(),
                now + FADE / 2,
            );
            released.extend(tracker.expire_previous(&mut lods, now + FADE * 2));
            assert_eq!(released, [1]);
            assert!(tracker.collect_faded(&lods, now + FADE * 2).is_empty());
            assert_eq!(*lods[&key].mesh, 2);
        }
    }

    #[test]
    fn a_reused_stand_in_waits_only_for_batches_that_need_it() {
        let key = TileKey {
            x: 0,
            z: 0,
            level: 1,
        };
        let start = Instant::now();
        let old_deadline = start + FADE;
        let finish = old_deadline + FADE / 2;
        // Only the first mesh reaches the edge of this view.
        let view = Frustum::boxed(Vec3::new(20., 0., 0.), Vec3::new(21., 1., 1.));
        for keep in [false, true] {
            let mut old = whole_tile(2, Some(start));
            old.previous = Some(Box::new(StandIn {
                mesh: 1,
                bounds: Bounds {
                    min: Vec3::ZERO,
                    max: Vec3::splat(32.),
                },
                since: Some(start),
            }));
            let mut released = Vec::new();
            let (shown, previous) = old.remesh(keep, |mesh| released.push(mesh));
            assert_eq!(released, [2]);
            let mut tracker = LodTracker::default();
            tracker.record_uploaded(key, shown.is_some(), previous.is_some());
            let mut lods = Tiles::default();
            lods.insert(
                key,
                Tile {
                    previous,
                    ..whole_tile(3, shown)
                },
            );

            // The next batch is still uploading at the old deadline.
            released.extend(tracker.expire_previous(&mut lods, old_deadline));
            let mut drawn = Vec::new();
            lods.visible(DVec3::ZERO, &view, old_deadline, &mut drawn);
            assert_eq!(drawn.len(), usize::from(keep));
            assert_tracker_matches(&tracker, &lods);
            tracker.finish_batch(
                &mut lods,
                FxHashSet::default(),
                None,
                &FxHashSet::default(),
                finish,
            );
            assert!(
                tracker
                    .expire_previous(&mut lods, finish + FADE / 2)
                    .is_empty()
            );
            released.extend(tracker.expire_previous(&mut lods, finish + FADE));
            assert_eq!(released, [2, 1]);
            assert!(!tracker.has_fading());
            assert_eq!(*lods[&key].mesh, 3);
        }
    }

    #[test]
    fn zoom_out_only_fades_over_complete_coverage_for_the_duration() {
        let start = Instant::now() + FADE;
        let parent = TileKey {
            x: -1,
            z: -1,
            level: 2,
        };
        // Three half-size quadrants and the fourth split once more.
        let children = [
            (-2, -2, 1),
            (-1, -2, 1),
            (-2, -1, 1),
            (-2, -2, 0),
            (-1, -2, 0),
            (-2, -1, 0),
            (-1, -1, 0),
        ]
        .map(|(x, z, level)| TileKey { x, z, level });
        let published = Some(start - FADE);
        for (count, shown, dying, fade) in [
            (1, published, None, false),
            (6, published, None, false),
            (7, published, Some(start - FADE / 2), false),
            (7, None, None, false),
            (7, published, None, true),
        ] {
            let mut lods = Tiles::default();
            let mut tracker = LodTracker::default();
            lods.insert(parent, whole_tile(1, None));
            tracker.record_uploaded(parent, false, false);
            let first = children[0];
            lods.insert(
                first,
                Tile {
                    dying,
                    ..whole_tile(2, shown)
                },
            );
            tracker.record_uploaded(first, shown.is_some(), false);
            if dying.is_some() {
                tracker.mark_dying(first);
            }
            for &child in &children[1..count] {
                lods.insert(child, whole_tile(2, published));
            }
            let mut reference = snapshot(&lods);
            let removed: FxHashSet<_> = children[..count].iter().copied().collect();
            reference_finish_batch(&mut reference, &removed, None, &FxHashSet::default(), start);
            tracker.finish_batch(&mut lods, removed, None, &FxHashSet::default(), start);
            assert_eq!(snapshot(&lods), reference);
            assert_tracker_matches(&tracker, &lods);
            assert_eq!(
                fade_code(lods[&parent].shown, parent.level, start).unwrap() != 0,
                fade,
                "{count} children, shown={shown:?}, dying={dying:?}"
            );
            assert_eq!(
                fade_code(lods[&parent].shown, parent.level, start + FADE),
                Some(0)
            );
        }
    }

    #[test]
    fn finish_batch_matches_full_scan_for_empty_and_non_empty_removals() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_millis(100);
        let t2 = t0 + Duration::from_millis(200);
        let parent = TileKey {
            x: 0,
            z: 0,
            level: 1,
        };
        let child0 = TileKey {
            x: 0,
            z: 0,
            level: 0,
        };
        let child1 = TileKey {
            x: 1,
            z: 0,
            level: 0,
        };
        let distant = TileKey {
            x: 10,
            z: 10,
            level: 1,
        };
        let cutout_tile = TileKey {
            x: -3,
            z: -4,
            level: 0,
        };
        let both_unshown_and_removed = TileKey {
            x: 5,
            z: 5,
            level: 0,
        };

        let mut fast = Tiles::default();
        let mut tracker = LodTracker::default();
        let upload = |lods: &mut Tiles<u32>,
                      tracker: &mut LodTracker,
                      key: TileKey,
                      keep: bool,
                      mesh_id: u32| {
            let (shown, previous) = match lods.remove(&key) {
                Some(old) => old.remesh(keep, |_| {}),
                None => (None, None),
            };
            tracker.record_uploaded(key, shown.is_some(), previous.is_some());
            lods.insert(
                key,
                Tile {
                    previous,
                    ..whole_tile(mesh_id, shown)
                },
            );
        };

        // Batch 1: pending.removed is empty (fast path) with unshown tiles + stand-in + large cutout.
        upload(&mut fast, &mut tracker, parent, false, 1);
        upload(&mut fast, &mut tracker, distant, false, 2);
        upload(&mut fast, &mut tracker, cutout_tile, false, 3);
        upload(&mut fast, &mut tracker, parent, true, 10);
        let mut ref_lods = snapshot(&fast);
        assert!(tracker.waiting_for_batch(&fast));

        let empty_removed = FxHashSet::default();
        let cutout_a: FxHashSet<(i32, i32)> = [(-3, -4), (0, 1)].into_iter().collect();
        let current_cutout = FxHashSet::default();
        tracker.finish_batch(
            &mut fast,
            empty_removed.clone(),
            Some(&cutout_a),
            &current_cutout,
            t0,
        );
        reference_finish_batch(
            &mut ref_lods,
            &empty_removed,
            Some(&cutout_a),
            &current_cutout,
            t0,
        );
        assert_eq!(snapshot(&fast), ref_lods);
        assert_tracker_matches(&tracker, &fast);
        assert!(!tracker.waiting_for_batch(&fast));
        // Empty removal shows new tiles whole immediately and arms stand-ins.
        let whole_t0 = t0.checked_sub(FADE).unwrap_or(t0);
        assert_eq!(fast[&parent].shown, Some(whole_t0));
        let previous = fast[&parent].previous.as_ref().unwrap();
        assert_eq!((previous.mesh, previous.since), (1, Some(t0)));

        // Batch 2: non-empty removed covering:
        // - `parent` replaced by finer `child0` & `child1` (over_replaced=true, alone=false)
        // - `distant` removed with nothing replacing it (alone=true)
        // - `cutout_tile` removed under near-chunk cutout (alone=false)
        // - `both_unshown_and_removed` uploaded then removed in the same batch
        // - absent key not in `lods`
        upload(&mut fast, &mut tracker, child0, false, 20);
        upload(&mut fast, &mut tracker, child1, false, 21);
        upload(&mut fast, &mut tracker, both_unshown_and_removed, false, 22);
        let mut ref_lods = snapshot(&fast);
        let removed: FxHashSet<TileKey> = [
            parent,
            distant,
            cutout_tile,
            both_unshown_and_removed,
            TileKey {
                x: 99,
                z: 99,
                level: 2,
            },
        ]
        .into_iter()
        .collect();
        tracker.finish_batch(&mut fast, removed.clone(), None, &cutout_a, t1);
        reference_finish_batch(&mut ref_lods, &removed, None, &cutout_a, t1);
        assert_eq!(snapshot(&fast), ref_lods);
        assert_tracker_matches(&tracker, &fast);
        assert_eq!(
            fast[&child0].shown,
            Some(t1),
            "fades in over replaced parent"
        );
        assert_eq!(fast[&parent].dying, Some(t1));
        assert!(!fast[&parent].alone, "replaced by child0/child1");
        assert_eq!(fast[&distant].dying, Some(t1));
        assert!(fast[&distant].alone, "out of range with no replacement");
        assert_eq!(fast[&cutout_tile].dying, Some(t1));
        assert!(!fast[&cutout_tile].alone, "covered by cutout column");
        assert_eq!(fast[&both_unshown_and_removed].shown, Some(t1));
        assert_eq!(fast[&both_unshown_and_removed].dying, Some(t1));
        assert!(!fast[&both_unshown_and_removed].alone);

        // Batch 3: re-removing already-dying keys must not overwrite dying timestamps.
        let mut ref_lods = snapshot(&fast);
        tracker.finish_batch(&mut fast, removed.clone(), None, &cutout_a, t2);
        reference_finish_batch(&mut ref_lods, &removed, None, &cutout_a, t2);
        assert_eq!(snapshot(&fast), ref_lods);
        assert_tracker_matches(&tracker, &fast);
        assert_eq!(fast[&distant].dying, Some(t1));
    }

    #[test]
    fn taken_columns_matches_linear_scan_across_levels_and_signs() {
        let current: FxHashSet<(i32, i32)> = [(-2, -2), (0, 0), (1, 1)].into_iter().collect();
        let cutout: FxHashSet<(i32, i32)> = [(-5, -3), (-2, -2), (0, 0), (3, -1), (4, 5)]
            .into_iter()
            .collect();
        let taken = TakenColumns::new(Some(&cutout), &current);
        let naive_list: Vec<_> = cutout
            .iter()
            .filter(|c| !current.contains(c))
            .copied()
            .collect();

        for level in 0..=4u8 {
            for x in -8..=8 {
                for z in -8..=8 {
                    let key = TileKey { x, z, level };
                    let [ox, _, oz] = key.origin();
                    let size = key.size();
                    let expected = naive_list.iter().any(|&(cx, cz)| {
                        (ox..ox + size).contains(&(cx * 16)) && (oz..oz + size).contains(&(cz * 16))
                    });
                    assert_eq!(
                        taken.overlaps(key, Some(&cutout), &current),
                        expected,
                        "mismatch for {key:?}"
                    );
                }
            }
        }
        let empty = TakenColumns::new(None, &current);
        assert!(!empty.overlaps(
            TileKey {
                x: 0,
                z: 0,
                level: 0,
            },
            None,
            &current,
        ));
    }

    #[test]
    fn tracker_reports_fading_until_dying_and_previous_drain() {
        let mut lods: Tiles<u32> = Tiles::default();
        let mut tracker = LodTracker::default();
        let key = TileKey {
            x: 1,
            z: 2,
            level: 1,
        };
        let t0 = Instant::now();
        let empty = FxHashSet::default();
        assert!(!tracker.has_fading());

        let mut tile = whole_tile(1, Some(t0));
        tile.previous = Some(Box::new(StandIn {
            mesh: 0,
            bounds: tile.bounds,
            since: Some(t0),
        }));
        lods.insert(key, tile);
        tracker.record_uploaded(key, true, true);
        assert!(tracker.has_fading(), "previous mesh is still fading");

        let expired = tracker.expire_previous(&mut lods, t0 + FADE);
        assert_eq!(expired, [0]);
        assert!(!tracker.has_fading());

        tracker.finish_batch(&mut lods, [key].into_iter().collect(), None, &empty, t0);
        assert!(tracker.has_fading(), "removed tile is still dying");

        for faded in tracker.collect_faded(&lods, t0 + FADE) {
            tracker.remove(&faded);
            lods.remove(&faded);
        }
        assert!(!tracker.has_fading());
    }
}
