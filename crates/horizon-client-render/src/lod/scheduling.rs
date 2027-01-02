//! Frame updates, replanning, coverage cutouts, and sample/mesh job scheduling.
use super::*;
use crate::{
    chunk::MIN_Y,
    fast_hash::{FxHashMap, FxHashSet},
    mesher::SectionMesh,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

impl Lod {
    /// Arms the world-entry first-load hold (`FirstLoad::Waiting`) so far
    /// terrain yields to the initial near load. Rebuilds in an already-loaded
    /// world (shader pack changes, resource reloads, toggling far terrain on)
    /// leave it unarmed.
    pub fn arm_first_load(&mut self) {
        self.first_load = FirstLoad::Waiting(std::time::Instant::now());
    }
    /// Whether the near terrain is still loading: far terrain then queues
    /// `SAMPLE_JOBS` at most, and on small machines holds back
    /// (`HELD_SAMPLE_STEP`).
    pub fn set_near_loading(&mut self, loading: bool) {
        self.first_load = self.first_load.step(loading, std::time::Instant::now());
        if loading && !self.near_loading {
            // The queue filled while nothing loaded nearby; the near chunks
            // must not wait behind it. Larger machines keep its first
            // `SAMPLE_JOBS`, small ones none, a first load (`limited`) one.
            let mut keep = if self.small {
                0
            } else if self.limited() {
                1
            } else {
                SAMPLE_JOBS
            };
            let dropped = drop_queued_samples(&self.shared, &mut self.pending, |_| {
                let kept = keep > 0;
                keep = keep.saturating_sub(1);
                kept
            });
            // Sampled again from the queue: they read what `refresh` announced.
            for key in &dropped {
                self.restale.remove(key);
            }
            // Back in line where `wanted_tiles` put them: the near terrain can
            // start and stop loading every few frames, and rebuilding the whole
            // queue each time cost more than the samples it held back.
            let camera = self.plan.camera;
            self.wanted.extend(dropped.into_iter().map(|key| {
                let class = if self.plan.split.contains(&key) {
                    BACKDROP
                } else if key.reach(camera) < self.plan.first {
                    SEAM
                } else {
                    REST
                };
                std::cmp::Reverse(Wanted {
                    class,
                    distance: i64::from(key.distance(camera)),
                    x: key.x,
                    z: key.z,
                    level: key.level,
                })
            }));
            // A sample may still be running: the held pace starts from now.
            self.held_sample_at = std::time::Instant::now();
        }
        self.near_loading = loading;
        self.shared.near_loading.store(loading, Ordering::Relaxed);
        let held = self.held();
        if self.shared.mesh_held.swap(held, Ordering::Release) && !held {
            self.shared.mesh_wake.notify_all();
        }
    }
    /// On small machines, far work waits while the near terrain loads: one
    /// sample job at a time (`HELD_SAMPLE_STEP`), no meshing and no detail.
    pub(super) fn held(&self) -> bool {
        self.small && self.near_loading
    }
    /// Through a world entry's first near load (`FirstLoad`), on machines
    /// with more than four threads (small ones keep `held`), far terrain keeps
    /// about one thread: one far job in flight at a time, a sample or a mesh,
    /// taking turns (`mesh_turn`), the nearest first, and no detail (no far
    /// decoration).
    pub(super) fn limited(&self) -> bool {
        !self.small && self.first_load.holding()
    }
    /// Far jobs queued or running: samples and meshes.
    pub(super) fn far_jobs_in_flight(&self) -> usize {
        self.pending.len() + self.outstanding_meshes
    }
    fn observed_detail(&self, key: (i32, i32)) -> Option<&Arc<ReducedColumns>> {
        let reduced = self.reduced.get(&key)?;
        Arc::ptr_eq(&reduced.columns, self.saved.get(&key)?).then_some(reduced)
    }
    pub(super) fn request_detail(&mut self, camera: [i32; 2]) {
        if horizon_threads::memory_budget::pressure()
            == horizon_threads::memory_budget::Pressure::Critical
        {
            // Out of memory: no new far detail is generated until the pressure eases; what the
            // masks say is missing is asked for again then.
            return;
        }
        if self.held()
            || self.limited()
            || self.detail_request_pending
            // Nothing new while summaries wait: a chunk whose detail is still
            // in the backlog has its mask clear, so it would be asked for
            // again, and answered from the cache at once. Without this the
            // backlog grew by a request every 250 ms and never drained --
            // 0.5 FPS, with `update` averaging 9.7 s a frame.
            || !self.detail_backlog.is_empty()
            || self.detail_request_at.elapsed() < std::time::Duration::from_millis(250)
        {
            return;
        }
        let mut keys: Vec<_> = self
            .active
            .iter()
            .filter(|key| {
                self.wants_detail(key) && self.detail_masks.get(key) != Some(&[u64::MAX; 4])
            })
            .copied()
            .collect();
        // Retiring fine columns are empty stand-ins, excluded from `active`
        // while their normal meshes still cover the gap. Request their detail
        // explicitly: neither the active-tile requests nor sampling an already
        // ready stand-in can fill it, so its GPU sections would never retire.
        // Not those whose summary is on its way: it is the column itself, and
        // the source's detail could be drawn for a few frames before it.
        keys.extend(retiring_detail(
            &self.plan,
            &self.retiring,
            |column| self.summary_on_its_way(column),
            &self.detail_masks,
        ));
        keys.sort_unstable_by_key(|key| {
            (!self.in_zoom_aim(*key, camera), key.distance(camera), *key)
        });
        let mut chunks = FxHashMap::default();
        for key in keys {
            let outside = !self.in_zoom_aim(key, camera);
            let [ox, _, oz] = key.origin();
            let stride = key.size() / 16;
            let mask = self.detail_masks.get(&key).copied().unwrap_or_default();
            for index in 0..256 {
                if mask[index / 64] & (1 << (index % 64)) == 0 {
                    let chunk = (
                        (ox + (index as i32 % 16) * stride).div_euclid(16),
                        (oz + (index as i32 / 16) * stride).div_euclid(16),
                    );
                    // A retiring column's tile is drawn soon: it needs its detail.
                    if self.full.contains(&chunk) {
                        self.detail_masks.entry(key).or_default()[index / 64] |= 1 << (index % 64);
                    } else {
                        chunks.entry(chunk).or_insert(outside);
                    }
                }
            }
            if chunks.len() >= DETAIL_REQUEST {
                break;
            }
        }
        let mut chunks: Vec<_> = chunks.into_iter().collect();
        chunks.sort_unstable_by_key(|&((x, z), outside)| {
            let dx = i64::from(x * 16 + 8 - camera[0]);
            let dz = i64::from(z * 16 + 8 - camera[1]);
            (outside, dx * dx + dz * dz, x, z)
        });
        chunks.truncate(DETAIL_REQUEST);
        let mut chunks: Vec<_> = chunks.into_iter().map(|(chunk, _)| chunk).collect();
        // A newly selected coarse tile can lack detail we already saw. The source
        // may disagree with that observation forever. Replay it under receive's
        // detail budget, looking it up again in case it changes before then.
        chunks.retain(|&key| {
            if self.observed_detail(key).is_none() {
                return true;
            }
            self.detail_backlog.push_back(Summary::Cached(key));
            false
        });
        if chunks.is_empty() {
            self.detail_request_at = std::time::Instant::now();
            return;
        }
        // As in `request_samples`: the far terrain threads take this lock too
        // and run behind the render thread, so never stall a frame waiting for
        // it. Busy now, leave `detail_request_at` untouched to retry next frame.
        let mut jobs = match self.shared.jobs.try_lock() {
            Ok(jobs) => jobs,
            Err(std::sync::TryLockError::WouldBlock) => return,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        };
        jobs.push_back(Job::RequestDetail {
            chunks,
            center: camera,
            refreshes: self.refreshes,
        });
        drop(jobs);
        self.detail_request_at = std::time::Instant::now();
        self.detail_request_pending = true;
        self.shared.wake.notify_all();
    }
    /// `aim` asks the tiles a zoomed view magnifies for finer detail
    /// ([`ZoomAim`]); `None` plans exactly as before.
    pub fn update(
        &mut self,
        camera: [f64; 3],
        detail: i32,
        distance: u32,
        covered: Option<FxHashSet<(i32, i32)>>,
        aim: Option<ZoomAim>,
    ) -> Vec<(TileKey, SectionMesh)> {
        let elevation =
            (((camera[1] - f64::from(MIN_Y + crate::chunk::HEIGHT)).clamp(0., 16384.)) as i32 / 32)
                * 32;
        let camera_y = camera[1].floor() as i32;
        let camera = [camera[0].floor() as i32, camera[2].floor() as i32];
        // Quantize the zoom camera height to section boundaries so moving a
        // block vertically does not rebuild the quadtree while zoomed. When no
        // zoom is active, keep `aim` as `None` so vertical motion inside the
        // world height band never triggers extra replans.
        let aim = aim.map(|aim| (aim, camera_y.div_euclid(ZOOM_Y_STEP) * ZOOM_Y_STEP));
        // Replan at chunk boundaries, not on every camera movement.
        // `ZoomAim` rounds its yaw and pitch, so a zoom held still keeps one
        // area and the quadtree is not rebuilt as the player nudges the mouse.
        let area = (
            [camera[0].div_euclid(16), camera[1].div_euclid(16)],
            detail,
            distance,
            elevation,
            self.reduced_detail,
            aim,
        );
        self.kept
            .set_scale(horizon_threads::memory_budget::pressure().scale());
        self.trim_saved(horizon_threads::memory_budget::scaled(MAX_SAVED, MIN_SAVED));
        if self.area != Some(area) {
            crate::spans::time("lod_plan", || {
                self.area = Some(area);
                self.replan(camera, detail, distance, elevation, aim);
            });
        } else if self.kept.due() {
            self.kept.trim();
        }
        let mut meshes = Vec::new();
        crate::spans::time("lod_results", || self.receive(&mut meshes));
        crate::spans::time("lod_retiring", || self.prune_retiring());
        // Uploaded over frames in this order (`Renderer::upload_lods`): a
        // tile is meshed clipped around its finer ones, so they go first,
        // and the nearest first, where far terrain meets the near chunks.
        meshes.sort_by_key(|(key, _)| (key.level, key.distance(camera)));
        crate::spans::time("lod_covered", || self.cover(covered));
        crate::spans::time("lod_return", || self.bring_back());
        if std::mem::take(&mut self.reselect) {
            self.rebuild_selection();
        }
        crate::spans::time("lod_request", || self.request_detail(camera));
        crate::spans::time("lod_wanted", || self.request_samples(camera));
        crate::spans::time("lod_dispatch", || self.dispatch_meshes(camera));
        crate::spans::time("lod_removed", || self.release_removed());
        self.publish_cutout_if_ready();
        meshes
    }
    /// Rebuilds the quadtree and the selection it implies. Only runs when the
    /// planned area changes (a chunk boundary), never per finished sample.
    pub(super) fn replan(
        &mut self,
        camera: [i32; 2],
        detail: i32,
        distance: u32,
        elevation: i32,
        aim: Option<(ZoomAim, i32)>,
    ) {
        let plan = Plan::with_previous(
            camera,
            detail,
            distance,
            &self.plan,
            elevation,
            self.reduced_detail,
            aim,
        );
        // A tile that leaves the range before it was drawn stops being
        // unknown to its neighbours (`Snapshot::planned_leaf`): they remesh
        // with walls against it, as against any terrain out of range.
        let gone: Vec<_> = self
            .plan
            .nodes
            .iter()
            .filter(|key| !plan.nodes.contains(key) && !self.ready.contains_key(key))
            .copied()
            .collect();
        self.plan = plan;
        self.kept.fit_to_view(self.plan.nodes.len());
        // Tiles leaving the plan are kept for a return, with their detail. Not
        // stale ones (their source has more), nor ones of cells a chunk wide or
        // less over the full-detail columns: never drawn there, they came back
        // as flat grey ground around the near terrain until it loaded.
        let leaving: Vec<_> = self
            .ready
            .keys()
            .filter(|key| !self.plan.nodes.contains(key))
            .copied()
            .collect();
        for key in leaving {
            let columns = self.ready.remove(&key).unwrap();
            if !self.stale.contains(&key) && !self.over_covered(key) {
                let mask = self.detail_masks.get(&key).copied();
                self.kept.keep(key, columns, mask);
            }
        }
        self.kept.trim();
        // Those the plan wants again come back (`bring_back`) instead of being
        // sampled: a level at a time, coarsest first. Not at the seam with the
        // near chunks (`Plan::stands_in`), sampled first and fresh there: kept
        // ones drew grey ground and the near chunks' caves until they loaded.
        let (returning, seam): (Vec<_>, Vec<_>) = self
            .plan
            .nodes
            .iter()
            .filter(|key| self.kept.contains(key) && !self.ready.contains_key(key))
            .copied()
            .partition(|key| self.plan.stands_in(*key));
        for key in seam {
            self.kept.take(&key);
        }
        self.returning = returning;
        self.returned_at = std::time::Instant::now();
        let nodes = &self.plan.nodes;
        self.mesh_samples.retain(|key| nodes.contains(key));
        // Queued tiles the view left are not sampled; a running one is dropped (`finish_sample`).
        drop_queued_samples(&self.shared, &mut self.pending, |key| {
            self.plan.nodes.contains(key)
        });
        self.stale.retain(|key| self.plan.nodes.contains(key));
        self.restale.retain(|key| self.plan.nodes.contains(key));
        self.detail_masks
            .retain(|key, _| self.plan.nodes.contains(key));
        let plan = &self.plan;
        self.summary_asks
            .retain(|&column| plan.needs_summary(column));
        // Complete resident columns need no duplicate noise work.
        let mut standins = Vec::new();
        let mut empty_standin: Option<Arc<TileColumns>> = None;
        for &key in &self.plan.by_level[0] {
            if self.covered.contains(&(key.x, key.z)) && !self.ready.contains_key(&key) {
                let standin = empty_standin.get_or_insert_with(TileColumns::empty).clone();
                self.ready.insert(key, standin);
                standins.push(key);
            }
        }
        self.rebuild_selection();
        for key in standins {
            self.refresh_path(key);
        }
        for key in gone {
            self.mark_side_neighbors_of(key, ALL_SIDES);
        }
    }
    /// Whether a tile of cells a chunk wide or less lies over a covered column.
    pub(super) fn over_covered(&self, key: TileKey) -> bool {
        if key.size() > 16 * CELLS as i32 {
            return false;
        }
        let [ox, _, oz] = key.origin();
        let size = key.size();
        if let Some([x0, z0, x1, z1]) = self.covered_bounds
            && (ox >= x1 || oz >= z1 || ox + size <= x0 || oz + size <= z0)
        {
            return false;
        }
        let chunks = (size / 16).max(1);
        (0..chunks * chunks).any(|i| {
            self.covered.contains(&(
                ox.div_euclid(16) + i % chunks,
                oz.div_euclid(16) + i / chunks,
            ))
        })
    }
    /// Whether a tile at the seam with the near chunks (`Plan::stands_in`)
    /// still waits for its samples.
    pub(super) fn seam_open(&self) -> bool {
        self.plan.nodes.iter().any(|key| {
            !self.plan.stands_in(*key)
                && !self.plan.split.contains(key)
                && !self.ready.contains_key(key)
        })
    }
    /// Takes kept tiles back into the plan, the coarsest level first, the next
    /// once the meshes are in: all of them at once left the sky showing
    /// through every tile not meshed yet, where sampling fills a view coarse
    /// first and refines it.
    pub(super) fn bring_back(&mut self) {
        if self.returning.is_empty() || self.unmeshed.len() > RETURN_BACKLOG {
            return;
        }
        let level = self
            .returning
            .iter()
            .map(|key| key.level)
            .max()
            .unwrap_or(0);
        if level <= RETURN_FINE_LEVEL
            && self.returned_at.elapsed() < RETURN_SEAM_WAIT
            && (self.near_loading || self.seam_open())
        {
            return;
        }
        let (now, later): (Vec<_>, Vec<_>) =
            self.returning.drain(..).partition(|key| key.level == level);
        self.returning = later;
        // Tiles forgotten meanwhile (`refresh`) are sampled: the queue skipped them.
        self.wanted_stale = true;
        let mut returned = Vec::new();
        for key in now {
            if self.ready.contains_key(&key) || self.pending.contains(&key) {
                continue;
            }
            if let Some((columns, mask)) = self.kept.take(&key) {
                self.ready.insert(key, columns);
                self.sync_sample(key);
                if let Some(mask) = mask {
                    self.detail_masks.insert(key, mask);
                }
                returned.push(key);
            }
        }
        if returned.is_empty() {
            return;
        }
        self.rebuild_selection();
        for key in returned {
            self.refresh_path(key);
        }
    }
    /// Recomputes every active tile after a plan change, then marks only the
    /// tiles whose selection changed (plus their neighbours).
    pub(super) fn rebuild_selection(&mut self) {
        self.reselect = false;
        let old = std::mem::take(&mut self.active);
        self.complete.clear();
        // The plan indexes nodes by level, children before parents. Plans
        // built by tests may not; sort those once.
        let keys: Vec<TileKey> = if self.plan.by_level.iter().any(|level| !level.is_empty()) {
            self.plan.by_level.iter().flatten().copied().collect()
        } else {
            let mut keys: Vec<_> = self.plan.nodes.iter().copied().collect();
            keys.sort_unstable_by_key(|key| (key.level, key.x, key.z));
            keys
        };
        for key in keys {
            let (complete, active) = self.evaluate(key);
            self.complete.insert(key, complete);
            if active {
                self.active.insert(key);
            }
        }
        self.mesh_version.retain(|key, _| self.active.contains(key));
        self.shown_version
            .retain(|key, _| self.active.contains(key));
        if let Some(hashes) = &mut self.mesh_hashes {
            hashes.retain(|key, _| self.active.contains(key));
        }
        self.dirty.retain(|key, _| self.active.contains(key));
        self.refining.retain(|key, _| self.active.contains(key));
        self.meshed.retain(|key| self.active.contains(key));
        self.unmeshed.retain(|key| self.active.contains(key));
        let inactive_waiting: Vec<_> = self
            .cutout_waiting
            .iter()
            .copied()
            .filter(|key| !self.active.contains(key))
            .collect();
        for key in inactive_waiting {
            self.transfer_cutout_wait(key);
        }
        self.removed_pending
            .retain(|key| !self.active.contains(key));
        let changed: Vec<_> = old.symmetric_difference(&self.active).copied().collect();
        for &key in &changed {
            self.sync_sample(key);
            if old.contains(&key) && !self.active.contains(&key) {
                self.cancel_mesh(key);
                self.removed_pending.insert(key);
                self.meshed.remove(&key);
                self.dirty.remove(&key);
            }
            self.mark_selection_changed(key);
        }
        self.wanted_stale = true;
    }
    pub(super) fn receive(&mut self, meshes: &mut Vec<(TileKey, SectionMesh)>) {
        let started = std::time::Instant::now();
        // What an earlier frame left, before anything new: a chunk's detail
        // must not overtake the detail of a chunk that arrived before it.
        while started.elapsed() < DETAIL_BUDGET {
            let Some(summary) = self.detail_backlog.pop_front() else {
                break;
            };
            self.apply_summary(summary);
        }
        while let Ok(done) = self.results.try_recv() {
            match done {
                Done::Detail(key, columns, asked) => self.take_summary(
                    Summary::Detail(key, columns, asked),
                    started.elapsed() < DETAIL_BUDGET,
                ),
                Done::Observed(key, columns) => self.take_summary(
                    Summary::Observed(key, columns),
                    started.elapsed() < DETAIL_BUDGET,
                ),
                Done::DetailRequested => self.detail_request_pending = false,
                Done::Sample { key, tile } => self.finish_tile(key, tile),
                Done::Mesh {
                    key,
                    version,
                    mesh,
                    canceled,
                } => {
                    self.outstanding_meshes = self.outstanding_meshes.saturating_sub(1);
                    self.accept_mesh(key, version, mesh, canceled.load(Ordering::Acquire), meshes);
                }
                Done::MeshCanceled { key, version } => {
                    self.outstanding_meshes = self.outstanding_meshes.saturating_sub(1);
                    if self.mesh_version.get(&key) == Some(&version) {
                        self.mesh_cancel.remove(&key);
                    }
                }
            }
        }
        self.shared.summaries_backlogged.store(
            self.detail_backlog.len() >= DETAIL_REQUEST,
            Ordering::Relaxed,
        );
    }
    /// Applies a summary while the frame has budget and nothing is already
    /// waiting, else leaves it for a later frame.
    pub(super) fn take_summary(&mut self, summary: Summary, within_budget: bool) {
        if within_budget && self.detail_backlog.is_empty() {
            self.apply_summary(summary);
        } else {
            self.detail_backlog.push_back(summary);
        }
    }
    /// A chunk's columns applied to the tiles over it.
    ///
    /// `refreshed_since` is tested here and not when the result arrives, so a
    /// refresh over the chunk while the summary waited still drops it: it was
    /// read before that refresh, and the tiles ask again with their bits
    /// clear.
    pub(super) fn apply_summary(&mut self, summary: Summary) {
        crate::spans::time("lod_detail", || match summary {
            Summary::Detail(key, _, asked) if self.refreshed_since(key, asked) => {}
            Summary::Detail(key, columns, _) => self.finish_detail(key, columns, true),
            Summary::Observed(key, columns) => self.finish_observed(key, columns),
            Summary::Cached(key) => {
                if let Some(columns) = self.observed_detail(key).cloned() {
                    self.marking_detail = true;
                    self.apply_detail(key, &columns);
                    self.marking_detail = false;
                }
            }
        });
    }
    /// A finished mesh: shown when it is newer than what the tile shows now.
    /// A result newer than the frame's current one is still useful while a
    /// newer job is pending — re-marking a tile re-dirties its neighbours and
    /// ancestors, so on a busy frontier the newest job is not the one that
    /// arrives next, and accepting only it left tiles unmeshed with their
    /// removals blocked.
    pub(super) fn accept_mesh(
        &mut self,
        key: TileKey,
        version: u64,
        mesh: SectionMesh,
        canceled: bool,
        meshes: &mut Vec<(TileKey, SectionMesh)>,
    ) {
        let settles = self.mesh_version.get(&key) == Some(&version)
            || self.refining.get(&key).is_some_and(|sent| version >= *sent);
        if canceled
            || !self.active.contains(&key)
            || self
                .shown_version
                .get(&key)
                .is_some_and(|shown| version <= *shown)
        {
            return;
        }
        self.shown_version.insert(key, version);
        if let Some(hashes) = &mut self.mesh_hashes {
            hashes.insert(key, digest_mesh(&mesh));
        }
        meshes.push((key, mesh));
        self.meshed.insert(key);
        // Only the newest revision settles the tile, or the one only detail came
        // after; an older one fills the frame and stays dirty, so the pending
        // job still runs.
        if settles {
            self.mesh_cancel.remove(&key);
            self.unmeshed.remove(&key);
            self.cutout_waiting.remove(&key);
        }
    }
    /// Takes the new full-detail columns, when they changed (`None`: not).
    pub(super) fn cover(&mut self, covered: Option<FxHashSet<(i32, i32)>>) {
        if let Some(full) = covered
            && self.full != full
        {
            let leaving: Vec<_> = self.full.difference(&full).copied().collect();
            if !self.keeps_observed {
                let plan = &self.plan;
                self.summary_asks.extend(
                    leaving
                        .iter()
                        .copied()
                        .filter(|&column| plan.needs_summary(column)),
                );
            }
            self.retiring.extend(leaving);
            self.retiring.retain(|column| !full.contains(column));
            self.summary_asks.retain(|column| !full.contains(column));
            self.full = full;
            // Departures just move from full to retiring, so their disjoint
            // union can only grow here. A returning column was still covered.
            if self.full.len() + self.retiring.len() > self.covered.len() {
                let added: Vec<_> = self.full.difference(&self.covered).copied().collect();
                self.change_coverage(&added, &[]);
            }
        }
    }
    /// Releases retiring columns whose replacement is ready, then leaves out
    /// the full-detail and retiring columns: tiles touching a change remesh.
    pub(super) fn prune_retiring(&mut self) {
        if self.retiring.is_empty() {
            return;
        }
        let (plan, ready, masks) = (&self.plan, &self.ready, &self.detail_masks);
        let mut retiring = std::mem::take(&mut self.retiring);
        let released: Vec<_> = retiring
            .extract_if(|&column| {
                // Keep a retiring column while its observed summary is still
                // pending for a planned far tile, even if an earlier visit
                // left a complete detail mask behind. A saved summary alone is
                // not detail: the tile may still be the empty covered stand-in.
                if self.summary_on_its_way(column) && plan.planned_leaf(column).is_some() {
                    return false;
                }
                plan.replaces(column, ready, |key| masks.get(&key) == Some(&[u64::MAX; 4]))
            })
            .collect();
        self.retiring = retiring;
        if !released.is_empty() {
            self.change_coverage(&[], &released);
        }
    }
    /// Update the cutout from the columns that crossed its edge. Mesh jobs
    /// keep their old snapshots; the pending cutout is superseded below.
    pub(super) fn change_coverage(&mut self, added: &[(i32, i32)], released: &[(i32, i32)]) {
        self.cutout_pending = None;
        let covered = Arc::make_mut(&mut self.covered);
        for column in released {
            covered.remove(column);
        }
        covered.extend(added.iter().copied());
        // After a render distance drop, avoid copying and walking tables
        // sized for the old view every time a few columns change.
        for columns in [&mut *covered, &mut self.retiring] {
            if columns.capacity() > 4096 && columns.capacity() > columns.len() * 4 {
                columns.shrink_to(256);
            }
        }
        let include = |bounds: Option<[i32; 4]>, &(x, z): &(i32, i32)| {
            Some(match bounds {
                None => [x * 16, z * 16, (x + 1) * 16, (z + 1) * 16],
                Some([x0, z0, x1, z1]) => [
                    x0.min(x * 16),
                    z0.min(z * 16),
                    x1.max((x + 1) * 16),
                    z1.max((z + 1) * 16),
                ],
            })
        };
        self.covered_bounds = if released.is_empty() {
            added.iter().fold(self.covered_bounds, include)
        } else {
            covered.iter().fold(None, include)
        };
        let changes = added.iter().chain(released);
        for &(x, z) in changes.clone() {
            self.invalidate_chunk(x, z);
        }
        let mut standins = Vec::new();
        let mut empty_standin: Option<Arc<TileColumns>> = None;
        for &(x, z) in added {
            let key = TileKey { x, z, level: 0 };
            if self.plan.nodes.contains(&key) && !self.ready.contains_key(&key) {
                let standin = empty_standin.get_or_insert_with(TileColumns::empty).clone();
                self.ready.insert(key, standin);
                standins.push(key);
            }
        }
        for key in standins {
            self.refresh_path(key);
        }
        for &(x, z) in changes {
            self.refresh_path(TileKey { x, z, level: 0 });
        }
        self.cutout_pending = Some(self.covered.clone());
        // Every active tile whose mesh clips an old/new covered column is
        // dirty now; the cutout waits for their replacement meshes, not for
        // every later job, nor for tiles that only wait for detail.
        self.cutout_waiting.extend(
            self.dirty
                .keys()
                .filter(|key| self.active.contains(key) && !self.refining.contains_key(key))
                .copied(),
        );
    }
    /// A waiting tile that left the selection is replaced by its active
    /// descendants; the cutout must wait for those meshes instead.
    pub(super) fn transfer_cutout_wait(&mut self, key: TileKey) {
        if !self.cutout_waiting.remove(&key) {
            return;
        }
        if key.level == 0 {
            return;
        }
        let mut descendants = Vec::new();
        self.collect_active_descendants(key, &mut descendants);
        self.cutout_waiting.extend(
            descendants
                .into_iter()
                .filter(|key| !self.meshed.contains(key)),
        );
    }
    /// Publishes the pending cutout once every active tile that had to stop
    /// clipping the changed columns has an accepted mesh.
    pub(super) fn publish_cutout_if_ready(&mut self) {
        if self.cutout_pending.is_none() || !self.cutout_waiting.is_empty() {
            return;
        }
        self.cutout = self.cutout_pending.take();
    }
    /// A coarser leaf without its first sample is not active yet. Two
    /// replans before sampling completes can move that leaf more than
    /// one level above the drawn tile. A reversal can request the tile itself.
    pub(super) fn awaiting_replacement_sample(&self, key: TileKey) -> bool {
        let Some((_, _, distance, ..)) = self.area else {
            return false;
        };
        // A parent at the edge of the view may reach farther than the plan.
        if key.reach(self.plan.camera) > (i64::from(distance.min(MAX_CHUNKS)) * 16).pow(2) {
            return false;
        }
        let mut leaf = key;
        while !self.plan.nodes.contains(&leaf) {
            if leaf.level >= MAX_LEVEL {
                return false;
            }
            leaf = leaf.parent();
        }
        self.complete.get(&leaf) == Some(&false)
            && !self.plan.split.contains(&leaf)
            && !self.retry.contains_key(&leaf)
    }
    /// Releases tiles whose every overlapping replacement already has a mesh.
    /// Quadtree tiles are nested or disjoint, so blocking is an ancestor test:
    /// O(pending + unm meshed active) tree walks, not pending x active.
    pub(super) fn release_removed(&mut self) {
        if self.removed_pending.is_empty() {
            return;
        }
        // A server may never supply a missing column or answer a request.
        let local = !self.keeps_observed
            && self
                .source
                .as_ref()
                .is_none_or(|source| source.waiting_samplers().is_none());
        let mut blocked = FxHashSet::default();
        for &removed in &self.removed_pending {
            let mut node = removed;
            let mut covered = false;
            loop {
                if self.active.contains(&node) {
                    covered = true;
                    if !self.meshed.contains(&node) {
                        blocked.insert(removed);
                        break;
                    }
                }
                if node.level >= MAX_LEVEL {
                    break;
                }
                node = node.parent();
            }
            if !covered && local && self.awaiting_replacement_sample(removed) {
                blocked.insert(removed);
            }
        }
        for &active in &self.unmeshed {
            let mut node = active;
            loop {
                if self.removed_pending.contains(&node) {
                    blocked.insert(node);
                }
                if node.level >= MAX_LEVEL {
                    break;
                }
                node = node.parent();
            }
        }
        let pending: Vec<_> = self.removed_pending.iter().copied().collect();
        for key in pending {
            if self.active.contains(&key) || blocked.contains(&key) {
                continue;
            }
            self.removed_pending.remove(&key);
            self.removed.push(key);
        }
        self.removed_pending
            .retain(|key| !self.active.contains(key));
    }
    /// Whether a dirty tile is waiting out [`REFINE_REMESH`].
    ///
    /// Tiles covered by an active [`ZoomAim`] cone skip the wait so zoomed
    /// detail lands while the zoom is held; every other tile keeps it.
    pub(super) fn waits_to_remesh(&self, key: &TileKey, camera: [i32; 2]) -> bool {
        if self.in_zoom_aim(*key, camera) {
            return false;
        }
        self.refining.contains_key(key)
            && self
                .recent_meshes
                .get(key)
                .is_some_and(|at| at.elapsed() < REFINE_REMESH)
    }
    /// Queues every dirty active tile with a shared immutable snapshot. One
    /// batch used to clone all maps and serialize the whole view on one worker.
    pub(super) fn dispatch_meshes(&mut self, camera: [i32; 2]) {
        if self.dirty.is_empty() || self.held() {
            return;
        }
        // Under load, let the pool drain and send one larger batch with one
        // snapshot instead of rebuilding the snapshot 20 times a second.
        if self.outstanding_meshes >= self.mesh_workers * 4 {
            return;
        }
        let limited = self.limited();
        if limited {
            if self.far_jobs_in_flight() > 0 {
                return;
            }
            // A sample goes next unless this mesh is dispatched.
            self.mesh_turn = false;
        }
        let now = std::time::Instant::now();
        self.recent_meshes
            .retain(|_, at| now.duration_since(*at) < REFINE_REMESH);
        // What stays dirty without being dispatched now.
        let mut waiting = Vec::new();
        let mut keys = Vec::new();
        for (&key, &version) in &self.dirty {
            if !self.active.contains(&key) || !self.ready.contains_key(&key) {
                continue;
            }
            if self.waits_to_remesh(&key, camera) {
                waiting.push((key, version));
            } else {
                keys.push((key, version));
            }
        }
        if keys.is_empty() {
            self.dirty.clear();
            self.dirty.extend(waiting);
            return;
        }
        if limited {
            // The nearest tile alone, whatever its level, so the ring grows
            // outward from the near terrain; the rest stay dirty.
            let first = keys
                .iter()
                .copied()
                .min_by_key(|(key, _)| (key.distance(camera), key.level, *key))
                .expect("checked above");
            keys = vec![first];
        }
        #[cfg(debug_assertions)]
        self.check_mesh_samples();
        // Build the COW snapshot and job batch before taking `shared.mesh_jobs`
        // so the render thread holds the worker mutex only for heap pushes.
        let snapshot = Arc::new(Snapshot {
            samples: self.mesh_samples.clone(),
            saved: self.saved.clone(),
            reduced: self.reduced.clone(),
            nodes: self.plan.nodes.clone(),
            split: self.plan.split.clone(),
        });
        let covered = self.covered.clone();
        let mut batch = Vec::with_capacity(keys.len());
        let mut cancels = Vec::with_capacity(keys.len());
        for (key, version) in keys {
            let finer = self.finer_of(key);
            let canceled = Arc::new(AtomicBool::new(false));
            cancels.push((key, canceled.clone()));
            // Screen-space urgency: nearer blocks cost more pixels per work.
            let priority = i64::from(key.distance(camera)) * 16 / i64::from(key.size());
            batch.push(MeshQueued {
                priority,
                order: version,
                job: MeshJob {
                    snapshot: snapshot.clone(),
                    key,
                    version,
                    finer,
                    covered: covered.clone(),
                    bounds: self.covered_bounds,
                    canceled,
                },
            });
        }
        let count = batch.len();
        // As in `request_samples`: the far meshing threads run behind the render thread, so it
        // never waits for this lock. Busy now, the dirty tiles stay dirty for the next frame.
        {
            let mut queued = match self.shared.mesh_jobs.try_lock() {
                Ok(queued) => queued,
                Err(std::sync::TryLockError::WouldBlock) => return,
                Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            };
            queued.extend(batch);
        }
        if limited {
            let (active, ready) = (&self.active, &self.ready);
            self.dirty
                .retain(|key, _| active.contains(key) && ready.contains_key(key));
            for (key, _) in &cancels {
                self.dirty.remove(key);
            }
        } else {
            self.dirty.clear();
            self.dirty.extend(waiting);
        }
        for (key, canceled) in cancels {
            self.refining.remove(&key);
            self.recent_meshes.insert(key, now);
            self.mesh_cancel.insert(key, canceled);
        }
        self.outstanding_meshes += count;
        self.counters.mesh_jobs += count as u64;
        self.shared.mesh_wake.notify_all();
    }
    /// Brings `mesh_samples` up to date for `key` after its `active` or `ready` changed.
    pub(super) fn sync_sample(&mut self, key: TileKey) {
        let samples = self.ready.get(&key).filter(|_| self.active.contains(&key));
        self.mesh_samples.set(key, samples);
    }
    /// `mesh_samples` holds every active tile's ready samples and nothing else (debug builds).
    #[cfg(debug_assertions)]
    pub(super) fn check_mesh_samples(&self) {
        let kept = self.mesh_samples.iter().count();
        let mut want = 0;
        for key in &self.active {
            if let Some(columns) = self.ready.get(key) {
                want += 1;
                let got = self.mesh_samples.get(key);
                assert!(
                    got.is_some_and(|got| Arc::ptr_eq(got, columns)),
                    "mesh samples of {key:?} out of date"
                );
            }
        }
        assert_eq!(
            kept, want,
            "mesh samples keep tiles no longer active or ready"
        );
    }
    pub(super) fn finer_of(&self, key: TileKey) -> Vec<TileKey> {
        if !self.plan.split.contains(&key) {
            return Vec::new();
        }
        let mut finer = Vec::new();
        self.collect_active_descendants(key, &mut finer);
        finer
    }
    pub(super) fn collect_active_descendants(&self, key: TileKey, out: &mut Vec<TileKey>) {
        for child in key.children() {
            if !self.plan.nodes.contains(&child) {
                continue;
            }
            if self.active.contains(&child) {
                out.push(child);
            }
            if self.plan.split.contains(&child) {
                self.collect_active_descendants(child, out);
            }
        }
    }
    pub(super) fn request_samples(&mut self, camera: [i32; 2]) {
        // Every sample slot busy: no tile can be requested this frame.
        let free = if self.held() {
            usize::from(
                self.pending.is_empty() && self.held_sample_at.elapsed() >= HELD_SAMPLE_STEP,
            )
        } else if self.limited() {
            // One far job at a time; a sampled tile is meshed before the next.
            usize::from(
                self.far_jobs_in_flight() == 0
                    && !(self.mesh_turn
                        && self
                            .dirty
                            .keys()
                            .any(|key| !self.waits_to_remesh(key, camera))),
            )
        } else {
            // `SAMPLE_JOBS` while the near terrain loads, the full queue
            // (`QUEUED_PER_SAMPLER` a thread) once it is in.
            let slots = if self.near_loading {
                SAMPLE_JOBS
            } else {
                self.sample_jobs
            };
            // Short of memory the queue shortens, to one job at the least: far tiles come in
            // slower, the near chunks and the frame keep the memory.
            let slots = horizon_threads::memory_budget::scaled(slots, 1);
            slots.saturating_sub(self.pending.len())
        };
        if free == 0 {
            return;
        }
        let now = std::time::Instant::now();
        if self.held() {
            self.held_sample_at = now;
        }
        // A tile whose sampling failed waits out `RETRY`; once it has, the
        // queue is rebuilt so the tile is asked again.
        let retrying = self.retry.len();
        self.retry.retain(|_, at| *at > now);
        if self.retry.len() != retrying {
            self.wanted_stale = true;
        }
        // The queue is rebuilt when the view moves a chunk, not scanned and
        // sorted on every frame.
        let view = [camera[0].div_euclid(16), camera[1].div_euclid(16)];
        if self.wanted_stale || self.wanted_at != Some(view) {
            self.rebuild_wanted(camera);
            self.wanted_at = Some(view);
            self.wanted_stale = false;
        }
        let mut issued = 0;
        // The far sampling threads take this lock too, and they run behind the render thread
        // (`far_terrain_current`): one preempted while holding it kept a frame waiting for over
        // 100 ms on a busy machine. Busy now, the requests go out next frame.
        let mut jobs = match self.shared.jobs.try_lock() {
            Ok(jobs) => jobs,
            Err(std::sync::TryLockError::WouldBlock) => return,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        };
        let queued = jobs
            .iter()
            .take_while(|job| matches!(job, Job::Sample(_)))
            .count();
        while issued < free {
            let Some(std::cmp::Reverse(wanted)) = self.wanted.pop() else {
                break;
            };
            let key = TileKey {
                x: wanted.x,
                z: wanted.z,
                level: wanted.level,
            };
            // Final tiles and the backdrop only (`wanted_tiles`).
            if self.pending.contains(&key)
                || self.sampled(key)
                || (self.plan.split.contains(&key) && wanted.class != BACKDROP)
                || !self.plan.nodes.contains(&key)
                || self.retry.contains_key(&key)
                || self.kept.contains(&key)
            {
                continue;
            }
            self.pending.insert(key);
            jobs.insert(queued + issued, Job::Sample(key));
            issued += 1;
        }
        drop(jobs);
        if issued > 0 {
            self.mesh_turn = self.limited();
            self.shared.wake.notify_all();
        }
    }
    /// Sampled, and not since `refresh`ed.
    pub(super) fn sampled(&self, key: TileKey) -> bool {
        self.ready.contains_key(&key) && !self.stale.contains(&key)
    }
    pub(super) fn rebuild_wanted(&mut self, camera: [i32; 2]) {
        self.wanted.clear();
        // A failed tile waits out its retry delay (`retry`) before it is asked again.
        let retry = &self.retry;
        self.wanted.extend(
            wanted_tiles(&self.plan, &self.ready, &self.stale, camera)
                .filter(|w| {
                    !retry.contains_key(&TileKey {
                        x: w.x,
                        z: w.z,
                        level: w.level,
                    })
                })
                .map(std::cmp::Reverse),
        );
    }

    #[cfg(test)]
    pub(super) fn snapshot(&self) -> Snapshot {
        Snapshot {
            samples: self
                .active
                .iter()
                .filter_map(|key| self.ready.get(key).map(|columns| (*key, columns.clone())))
                .collect(),
            saved: self.saved.clone(),
            reduced: self.reduced.clone(),
            nodes: self.plan.nodes.clone(),
            split: self.plan.split.clone(),
        }
    }
    #[cfg(test)]
    pub(super) fn mesh(&self, key: TileKey) -> SectionMesh {
        let finer = self.finer_of(key);
        let input = self.snapshot().mesh_input(key, finer);
        let mut spans = columns::FlatSpans::default();
        input.unpack(&mut spans);
        let columns = input.columns(&spans);
        let edges = input.edges(&spans);
        mesh::Mesher::default().mesh(
            key,
            &columns,
            &self.covered,
            self.covered_bounds,
            self.context.as_deref().expect("test mesh context"),
            &edges,
            &input.finer,
        )
    }
}
