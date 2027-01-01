//! Streaming update planning, commit orchestration, relighting, and mesh/proto helpers.
use super::*;
use crate::{
    chunk::Chunk,
    fast_hash::{FxHashMap, FxHashSet},
    light::LightChanges,
    mesher::{ModelData, SectionMesh},
    world::World,
};
use smallvec::SmallVec;
use std::{collections::VecDeque, sync::Arc};

pub(super) fn plan_unloads(world: &World, unload: impl Fn(i32, i32) -> bool) -> Vec<(i32, i32)> {
    world
        .chunks
        .keys()
        .copied()
        .filter(|&(x, z)| unload(x, z))
        .collect()
}

pub(super) fn commit_unloads(world: &mut World, keys: &[(i32, i32)]) -> Vec<Arc<Chunk>> {
    keys.iter()
        .filter_map(|&key| world.unload_chunk(key))
        .collect()
}

pub struct StreamingUpdate {
    pub(super) uploads: Vec<((i32, i32, i32), SectionMesh)>,
    pub(super) sweep: bool,
    pub(super) far: Vec<(i32, i32)>,
    pub(super) paused: bool,
}

impl StreamingUpdate {
    /// Live columns this sweep will remove at commit. Save them while the
    /// world still owns their chunk state, light and capability generations.
    pub fn planned_unloads(&self) -> &[(i32, i32)] {
        &self.far
    }

    /// A refused save postpones just the dirty columns until another sweep.
    pub fn defer_dirty_unloads(&mut self, world: &World) {
        self.far.retain(|key| !world.modified.contains(key));
    }
}

/// Result of processing generation results, pausing before a late full save.
pub enum PlanStep {
    Ready(StreamingUpdate),
    Save { chunk: Chunk, resume: PlanResume },
}

/// A save step is pending, ready for proto submission, or paused at a late full chunk.
pub enum SaveStep {
    Pending,
    Full(Chunk),
    Protos(Vec<ProtoSave>),
}

/// Work retained while a late full-chunk save callback runs.
pub struct PlanResume {
    pub(super) sweep: bool,
    pub(super) uploads: Vec<((i32, i32, i32), SectionMesh)>,
    pub(super) stale: Vec<((i32, i32, i32), SectionMesh)>,
    pub(super) stale_sequences: SmallVec<[u64; 8]>,
    pub(super) deferred: std::vec::IntoIter<Done>,
    pub(super) received: VecDeque<Done>,
}

/// A streaming update paused before scheduling generation after proto checkout.
pub struct StreamingCommit {
    pub(super) uploads: Vec<((i32, i32, i32), SectionMesh)>,
    pub(super) removed: Vec<Arc<Chunk>>,
    pub(super) paused: bool,
}

impl Streaming {
    /// Advance streaming: collect finished work, then schedule more.
    /// Returns meshes ready for upload and columns that were unloaded.
    pub fn update(
        &mut self,
        world: &mut World,
    ) -> (Vec<((i32, i32, i32), SectionMesh)>, Vec<Arc<Chunk>>) {
        let plan = self.plan_update(world);
        self.finish_update(world, plan)
    }

    /// Collect completed work and plan removals without removing live chunks.
    pub fn plan_update(&mut self, world: &mut World) -> StreamingUpdate {
        let mut step = self.begin_plan_update(world);
        loop {
            match step {
                PlanStep::Ready(plan) => return plan,
                PlanStep::Save { chunk, resume } => {
                    self.save_finished(chunk);
                    step = self.resume_plan_update(world, resume);
                }
            }
        }
    }

    /// Start planning, yielding before any late-generated column is saved.
    pub fn begin_plan_update(&mut self, world: &mut World) -> PlanStep {
        if !self.alias.same(world.chunks.alias()) {
            self.set_alias(world.chunks.alias().clone());
        }
        let mut hz_laps = crate::spans::laps();
        world.mesh_reads_two_above = self
            .shared
            .context
            .read()
            .unwrap()
            .render
            .connected
            .reads_two_above();
        if self.paused {
            return PlanStep::Ready(StreamingUpdate {
                uploads: Vec::new(),
                sweep: false,
                far: Vec::new(),
                paused: true,
            });
        }
        if self.alias.is_some() {
            self.center = self.alias.chunk(self.center.0, self.center.1);
            for (centre, _) in &mut self.extra {
                *centre = self.alias.chunk(centre.0, centre.1);
            }
            // The pregeneration band moves with its corner, as the alias moves every chunk near
            // a position with it (`ChunkAlias::stored`): its chunks are asked for, kept and
            // finished at stored positions like the player's.
            if let Some(band) = &mut self.band {
                let (x, z) = self.alias.chunk(band.x0, band.z0);
                band.shift(x - band.x0, z - band.z0);
            }
        }
        ExtraCover::refresh(&mut self.cover, &self.extra);
        if self.forced.is_empty() {
            self.forced_cover = None;
        } else {
            ForcedCover::refresh(&mut self.forced_cover, &self.forced);
        }
        self.cover_current = true;
        // The sweeps below walk every loaded column and proto chunk. Run them
        // at once when the view moves and every eighth tick otherwise: a
        // column can stay a little past the edge without anyone noticing.
        let area = (self.center, self.radius);
        // The sweep unloads columns, saving them and dropping their block entities' bindings:
        // never while a transaction is open, whose values may still be tentative. A due sweep
        // waits for the next update instead.
        let sweep = !self.between_ticks
            && (area != self.scan_area || self.scan_age >= 8)
            && !world.block_entities.defers_retirement();
        if sweep {
            (self.scan_area, self.scan_age) = (area, 0);
            if !self.foreign.is_empty() {
                let mut foreign = std::mem::take(&mut self.foreign);
                let before = foreign.len();
                let (ranges, decorates) = (self.ranges(), self.decorates);
                foreign.retain(|&(x, z)| !self.owns(x, z) && ranges.requested(x, z, decorates));
                if foreign.len() != before {
                    // Wanted again: the next scan plans afresh, with them.
                    self.generation_scan.invalidate();
                }
                self.foreign = foreign;
            }
        } else if !self.between_ticks {
            self.scan_age = self.scan_age.saturating_add(1);
        }
        self.requeue();
        if self.remote && self.mesh {
            self.relight_arrivals(world);
        } else {
            self.relight_edits(world);
        }
        hz_laps.lap("st_relight_edits");
        let deferred = std::mem::take(&mut self.deferred).into_iter();
        let mut received = std::mem::take(&mut self.received_scratch);
        self.shared.done.take_into(&mut received);
        self.resume_plan_update(
            world,
            PlanResume {
                sweep,
                uploads: Vec::new(),
                stale: Vec::new(),
                stale_sequences: SmallVec::new(),
                deferred,
                received,
            },
        )
    }

    /// Resume processing the same batch after the caller saves a late column.
    pub fn resume_plan_update(&mut self, world: &mut World, mut resume: PlanResume) -> PlanStep {
        let mut hz_laps = crate::spans::laps();
        while let Some(done) = resume
            .deferred
            .next()
            .or_else(|| resume.received.pop_front())
        {
            match done {
                Done::Proto(x, z, proto, decorated) => {
                    self.generating.remove(&(x, z));
                    if world.chunks.contains_key(&(x, z)) {
                        self.light_views.remove(&(x, z));
                    } else if !self.generated(&proto) {
                        // The generation failed (`VanillaTerrain::proto` logs
                        // it): the column is not generated, so the record goes
                        // no further. It is not asked for again while the area
                        // or a forced chunk's ring asks for it (one warn per
                        // attempt, not one per frame); once the sweep drops the
                        // mark it is asked for again.
                        self.light_views.remove(&(x, z));
                        self.failed.insert((x, z));
                        self.ready.touch((x, z), ready_columns::LOST);
                    } else if self.in_range(x, z, 4) || self.near_finished(x, z, 2) {
                        self.light_views.remove(&(x, z));
                        self.protos.insert((x, z), Some(proto));
                        if decorated || !self.decorates {
                            self.decorated.insert((x, z));
                        }
                        self.ready.touch((x, z), ready_columns::DECORATED);
                    }
                    self.column_settled((x, z), world);
                }
                Done::Decorated(x, z, region, finals, writes) => {
                    self.receive_decorated(x, z, *region, finals, writes, world)
                }
                Done::Generated(chunk, read) => {
                    if let Some(chunk) = self.receive_generated(chunk, read, world) {
                        return PlanStep::Save { chunk, resume };
                    }
                }
                Done::Saved(protos) => self.receive_saved(protos, world),
                Done::LightView(x, z, proto, view) => {
                    self.receive_light_view(x, z, proto, view, world)
                }
                Done::Lit(x, z, sections, seq) => {
                    if self.lighting.get(&(x, z)) != Some(&seq) {
                        continue;
                    }
                    self.lighting.remove(&(x, z));
                    self.apply_lit(world, x, z, sections);
                }
                Done::LitFour(columns, lights) => {
                    for (((x, z), seq), sections) in columns.into_iter().zip(*lights) {
                        if self.lighting.get(&(x, z)) == Some(&seq) {
                            self.lighting.remove(&(x, z));
                            self.apply_lit(world, x, z, sections);
                        }
                    }
                }
                Done::Meshed(x, sy, z, mesh, seq) => {
                    if self.meshing.get(&(x, sy, z)) != Some(&seq) {
                        resume.stale.push(((x, sy, z), mesh));
                        resume.stale_sequences.push(seq);
                        continue;
                    }
                    // Its column unloaded while it was meshed: nothing would
                    // ever remove the uploaded section.
                    if !world.chunks.contains_key(&(x, z)) {
                        self.meshing.remove(&(x, sy, z));
                        resume.stale.push(((x, sy, z), mesh));
                        continue;
                    }
                    self.meshing.remove(&(x, sy, z));
                    self.compile_started.insert((x, sy, z), seq);
                    self.meshed_total += 1;
                    // Meshed in full though it could have waited: it had block entities.
                    if !mesh.deferred {
                        self.deferral.keep(x, sy, z);
                    }
                    resume.uploads.push(((x, sy, z), mesh));
                }
            }
        }
        hz_laps.lap("st_results");
        if resume.received.capacity() > 1024 {
            resume.received.shrink_to(256);
        }
        self.received_scratch = resume.received;
        if !resume.stale_sequences.is_empty() {
            let mut queue = self.shared.queue.lock().unwrap();
            for seq in resume.stale_sequences {
                queue.cancelled_meshes.remove(&seq);
            }
        }
        self.free(resume.stale);
        let far = if resume.sweep && !self.remote {
            let ranges = self.ranges();
            let decorates = self.decorates;
            plan_unloads(world, |x, z| {
                !self.owns(x, z) || ranges.unloaded(x, z, decorates)
            })
        } else {
            Vec::new()
        };
        PlanStep::Ready(StreamingUpdate {
            uploads: resume.uploads,
            sweep: resume.sweep,
            far,
            paused: false,
        })
    }

    /// Commit a planned update after the caller has finished with live chunks.
    pub fn finish_update(
        &mut self,
        world: &mut World,
        plan: StreamingUpdate,
    ) -> (Vec<((i32, i32, i32), SectionMesh)>, Vec<Arc<Chunk>>) {
        let (commit, protos) = self.prepare_commit(world, plan);
        self.submit_commit(world, commit, protos)
    }

    /// Submit a prepared commit's proto saves, then schedule the next round
    /// of work (`complete_commit`). Splitting `finish_update` here lets the
    /// caller snapshot the protos between the two: the mod hooks on a proto
    /// save run before its save job starts.
    pub fn submit_commit(
        &mut self,
        world: &mut World,
        commit: StreamingCommit,
        protos: Vec<ProtoSave>,
    ) -> (Vec<((i32, i32, i32), SectionMesh)>, Vec<Arc<Chunk>>) {
        self.submit_protos(protos);
        self.complete_commit(world, commit)
    }

    /// Remove planned columns and check out proto saves before further scheduling.
    pub fn prepare_commit(
        &mut self,
        world: &mut World,
        plan: StreamingUpdate,
    ) -> (StreamingCommit, Vec<ProtoSave>) {
        let StreamingUpdate {
            uploads,
            sweep,
            far,
            paused,
        } = plan;
        if paused {
            return (
                StreamingCommit {
                    uploads,
                    removed: Vec::new(),
                    paused: true,
                },
                Vec::new(),
            );
        }
        let mut hz_laps = crate::spans::laps();
        let mut removed = Vec::new();
        let mut proto_saves = Vec::new();
        if sweep {
            if !far.is_empty() {
                for key in &far {
                    self.decorated.remove(key);
                }
                removed = commit_unloads(world, &far);
                for key in &far {
                    world.entities_pending.remove(key);
                    self.lit.remove(key);
                    self.meshed.remove(key);
                    self.deferral.built.remove(key);
                    self.lighting.remove(key);
                    self.light_snapshots.remove(key);
                    self.light_raced.remove(key);
                    world.dirty_sections.take_column(key.0, key.1);
                }
                let far_set: FxHashSet<(i32, i32)> = far.iter().copied().collect();
                let mut cancelled = SmallVec::<[u64; 8]>::new();
                forget_pending_sections(
                    &mut self.meshing,
                    &mut self.compile_started,
                    &mut self.waiting,
                    &far_set,
                    world.layout().sections() as i32,
                    |seq| cancelled.push(seq),
                );
                if !cancelled.is_empty() {
                    self.shared
                        .queue
                        .lock()
                        .unwrap()
                        .cancelled_meshes
                        .extend(cancelled);
                }
            }
            // A column whose generation failed is asked for again only once it
            // is wanted again: the sweep drops the mark when neither the area
            // nor a forced chunk's generation ring asks for the column, so the
            // next request is a retry and not a per-frame one.
            let wanted: FxHashSet<(i32, i32)> = {
                let ranges = self.ranges();
                let decorates = self.decorates;
                let reach = if decorates {
                    FORCED_TERRAIN_RING
                } else {
                    FORCED_FEATURES_RING
                };
                self.failed
                    .iter()
                    .copied()
                    .filter(|&(x, z)| {
                        ranges.requested(x, z, decorates) || ranges.forced_within(x, z, reach)
                    })
                    .collect()
            };
            self.failed = wanted;
            // Drop far proto chunks that are not checked out.
            if !self.protos.is_empty() {
                let (center, r4) = (self.center, i64::from(self.radius + 4));
                let ranges = self.ranges();
                let far: Vec<(i32, i32)> = self
                    .protos
                    .iter()
                    .filter(|&(&(x, z), p)| {
                        // Far at every alias (an aliased level's areas sit at stored chunks).
                        p.is_some()
                            && ranges.images(x, z).all(|(x, z)| {
                                (self.radius < 0
                                    || i64::from(x - center.0).pow(2)
                                        + i64::from(z - center.1).pow(2)
                                        > r4 * r4)
                                    && !ranges.in_extra(x, z, 4)
                                    && !ranges.in_band(x, z, 4)
                                    && !ranges.forced_within(x, z, FORCED_TERRAIN_RING)
                            })
                    })
                    .map(|(k, _)| *k)
                    .collect();
                if !far.is_empty() {
                    self.generation_scan.invalidate();
                    self.decorated_scan.dirty = true;
                    self.ready.reset();
                    // Those decoration wrote to are saved first (see
                    // `ChunkGenerator::save_protos`), and dropped once back.
                    let written = drop_unsaved_protos(
                        far,
                        &mut self.written,
                        &mut self.protos,
                        &mut self.light_views,
                        &mut self.decorated,
                        &self.finishing,
                        world,
                    );
                    if !written.is_empty() {
                        proto_saves = self.checkout_protos(written);
                    }
                }
            }
        }
        hz_laps.lap("st_sweep");
        (
            StreamingCommit {
                uploads,
                removed,
                paused: false,
            },
            proto_saves,
        )
    }

    /// Resume an update after submitting its proto saves.
    pub fn complete_commit(
        &mut self,
        world: &mut World,
        commit: StreamingCommit,
    ) -> (Vec<((i32, i32, i32), SectionMesh)>, Vec<Arc<Chunk>>) {
        let StreamingCommit {
            mut uploads,
            removed,
            paused,
        } = commit;
        if paused {
            // Nothing is scheduled meanwhile: the first update after a pause
            // counts as a first one, not as a long gap.
            self.edge_since = None;
            self.scheduled_at = None;
            return (uploads, removed);
        }
        let mut light = std::mem::take(&mut self.light_scratch);
        light.clear();
        let mut gone = std::mem::take(&mut self.gone_scratch);
        gone.clear();
        let mut candidates = std::mem::take(&mut self.mesh_candidates_scratch);
        candidates.clear();
        let mut hz_laps = crate::spans::laps();
        // The marks only lose a column when what keeps it (a proto, a finishing job, a resident or lent
        // chunk) goes: while those only come, the pass finds nothing.
        let seen = DecoratedSeen::of(self, world);
        let (due, changed) = self.decorated_scan.due(seen, world);
        {
            let (protos, finishing) = (&self.protos, &self.finishing);
            let lent = self.lent.as_deref();
            let kept = |k: &(i32, i32)| {
                protos.contains_key(k)
                    || finishing.contains(k)
                    || world.chunks.contains_key(k)
                    || lent.is_some_and(|l| l.contains(k))
            };
            if due || !removed.is_empty() {
                self.decorated.retain(kept);
            } else {
                debug_assert!(
                    !changed || self.decorated.iter().all(kept),
                    "a decorated mark outlived its column"
                );
            }
        }
        self.follow_ready_columns(world);
        debug_assert!(
            self.finds_every_finishable(world),
            "a chunk that can be finished was not looked at"
        );
        // Finalize chunks whose neighbourhood is decorated. Not after `abort_generation`, nor
        // decorate below: no worker would run the job, and its proto chunks would miss the save.
        let aborted = self
            .shared
            .aborted
            .load(std::sync::atomic::Ordering::Relaxed);
        if !aborted && !self.protos.is_empty() {
            let mut finalize = std::mem::take(&mut self.finalize_scratch);
            finalize.clear();
            {
                let ranges = self.ranges();
                finalize.extend(
                    present_protos(&self.protos, self.ready.columns())
                        .filter(|&key| self.finishable(&ranges, world, key)),
                );
            }
            for (x, z) in finalize.drain(..) {
                let proto = self
                    .protos
                    .remove(&(x, z))
                    .flatten()
                    .expect("present proto");
                self.light_views.remove(&(x, z));
                self.finishing.insert((x, z));
                self.written.remove(&(x, z));
                let read = self.read_under(x, z);
                let shared = self.own.is_some() || self.own_changes > 0;
                self.submit(Some((x, z)), 0, Job::Finish(proto, (x, z), read, shared));
            }
            self.finalize_scratch = finalize;
        }
        hz_laps.lap("st_finalize");
        // The jobs kept in flight per worker last until the next update when
        // updates come once a period or faster. A tick over 50 ms leaves
        // `pump_chunks` no slack, so the next update is a whole tick away:
        // as many periods' worth keep the workers busy until then (#11755).
        let now = std::time::Instant::now();
        let gap = self
            .scheduled_at
            .map(|at| now.saturating_duration_since(at));
        let scale = gap.map_or(1, |gap| in_flight_scale(gap, UPDATE_PERIOD));
        if !self.between_ticks {
            self.scheduled_at = Some(now);
        }
        // Decorate chunks whose 3x3 proto neighbourhood is available, in
        // vanilla's order: decoration is order dependent where write regions
        // overlap (see `DecorationOrder`).
        let workers = self.workers;
        let area = Some((self.center, self.radius));
        if self.decorates
            && (self.order_area != area || self.decoration_order.outgrown(&self.alias))
        {
            let (decorated, chunks) = (&self.decorated, &world.chunks);
            // The render distance is the server view distance in singleplayer.
            self.decoration_order
                .reassign(self.center, self.radius, &self.alias, |x, z| {
                    decorated.contains(&(x, z)) || chunks.contains_key(&(x, z))
                });
            self.order_area = area;
            // A chunk that was held back may be free to go now.
            self.ready.reset();
            let ranges = Ranges {
                center: self.center,
                radius: self.radius,
                extra: &self.extra,
                forced: &self.forced,
                cover: ExtraCover::current(&self.cover, &self.extra, self.cover_current),
                forced_cover: self.forced_cover.as_ref().filter(|_| self.cover_current),
                band: self.band.as_ref(),
                alias: &self.alias,
            };
            retain_decoration_order(&mut self.decoration_order, &ranges, &self.protos);
        }
        // Its features cannot be taken back, so nothing is decorated until the ranks are final:
        // in a region, until the server has counted the move that led to them. A thread that waits
        // for a chunk now cannot wait for the server's tick too: what that chunk and its light
        // need, those within two of it, is decorated, and nothing else.
        let unsettled = |_: &(i32, i32)| !self.decoration_order.settled(&self.alias);
        let needed: Option<FxHashSet<(i32, i32)>> = self.pumping.filter(unsettled).map(|(x, z)| {
            (-2..=2)
                .flat_map(|dz| (-2..=2).map(move |dx| (x + dx, z + dz)))
                .map(|(x, z)| self.stored(x, z))
                .collect()
        });
        if self.decorates
            && !aborted
            && self.decorating < workers * 2 * scale
            && !self.protos.is_empty()
            && (needed.is_some() || self.decoration_order.settled(&self.alias))
        {
            let columns = needed.as_ref().or(self.ready.columns());
            // Out for the call: ranking reads the streamer's ranges.
            let mut order = std::mem::take(&mut self.decoration_order);
            let mut wanted = {
                let ranges = Ranges {
                    center: self.center,
                    radius: self.radius,
                    extra: &self.extra,
                    forced: &self.forced,
                    cover: ExtraCover::current(&self.cover, &self.extra, self.cover_current),
                    forced_cover: self.forced_cover.as_ref().filter(|_| self.cover_current),
                    band: self.band.as_ref(),
                    alias: &self.alias,
                };
                let wait = self.decoration_wait(&ranges, world);
                decoration_queue(
                    &mut order,
                    present_protos(&self.protos, columns).filter(|&(x, z)| wait.wants(x, z)),
                    |x, z| ranges.priority(x, z),
                )
            };
            self.decoration_order = order;
            if needed.is_none() {
                self.ready.looked_at();
            }
            if !wanted.is_empty() {
                // Cache expensive neighbourhood checks for this pass (#18403).
                // For ordinary terrain the target check is cheaper than filling a map.
                let waiting: std::cell::RefCell<FxHashMap<(i32, i32), bool>> = Default::default();
                while let Some(std::cmp::Reverse((_, x, z))) = wanted.pop() {
                    if self.decorating >= workers * 2 * scale {
                        self.ready.keep((x, z));
                        for std::cmp::Reverse((_, x, z)) in wanted.drain() {
                            self.ready.keep((x, z));
                        }
                        break;
                    }
                    let alias = self.alias.clone();
                    let stored = move |x: i32, z: i32| alias.chunk(x, z);
                    let wait = DecorationWait {
                        ranges: &self.ranges(),
                        world,
                        decorated: &self.decorated,
                        protos: &self.protos,
                        generating: &self.generating,
                        failed: &self.failed,
                        saves_beside_final: self.saves_beside_final,
                    };
                    if self
                        .decoration_order
                        .blocked_stored(x, z, stored, |nx, nz| {
                            if needed.as_ref().is_some_and(|n| !n.contains(&(nx, nz))) {
                                return false;
                            }
                            if wait.needs_neighbour_checks() {
                                return *waiting
                                    .borrow_mut()
                                    .entry((nx, nz))
                                    .or_insert_with(|| wait.waits_for(nx, nz));
                            }
                            wait.waits_for(nx, nz)
                        })
                    {
                        continue;
                    }
                    // On an aliased level a neighbour across the aliased edge is its stored chunk:
                    // the region's slots hold it where its alias lies.
                    let keys: [(i32, i32); 9] = std::array::from_fn(|i| {
                        world
                            .chunks
                            .canonical((x + (i as i32 % 3) - 1, z + (i as i32 / 3) - 1))
                    });
                    // A final neighbour cannot be generated again: a generator that
                    // can decorates beside it (a chunk of an older world), writing
                    // into it as vanilla's features do; the others skip decoration
                    // (worlds saved before proto chunks were saved get here: their
                    // final chunks' neighbours are generated again).
                    if keys.iter().any(|k| self.decorating_finals.contains(k)) {
                        continue;
                    }
                    let has_final = keys.iter().any(|k| world.chunks.contains_key(k));
                    if has_final && !self.saves_beside_final {
                        self.decorated.insert((x, z));
                        self.ready.touch((x, z), ready_columns::DECORATED);
                        waiting.borrow_mut().insert((x, z), false);
                        continue;
                    }
                    if !keys.iter().all(|k| {
                        world.chunks.contains_key(k) || matches!(self.protos.get(k), Some(Some(_)))
                    }) {
                        continue;
                    }
                    let finals: Vec<(usize, Chunk)> = keys
                        .iter()
                        .enumerate()
                        .filter_map(|(i, k)| Some((i, (**world.chunks.get(k)?).clone())))
                        .collect();
                    let region: Box<[Proto; 9]> = Box::new(std::array::from_fn(|i| {
                        let k = &keys[i];
                        if finals.iter().any(|(f, _)| *f == i) {
                            return Box::new(()) as Proto;
                        }
                        self.light_views.remove(k);
                        self.protos
                            .insert(*k, None)
                            .flatten()
                            .expect("present proto")
                    }));
                    self.decorating += 1;
                    self.decorating_finals
                        .extend(finals.iter().map(|(i, _)| keys[*i]));
                    self.submit(Some((x, z)), 1, Job::Decorate(x, z, region, finals));
                }
            }
        }
        debug_assert!(
            self.leaves_no_decoration_behind(world),
            "a chunk that can be decorated was not looked at"
        );
        hz_laps.lap("st_decorate");
        self.schedule_generation(world, workers * 3 * scale);
        hz_laps.lap("st_generate");
        // Lighting once all neighbours exist, nearest first and only as
        // much of it as the workers can chew. Vanilla's light engine also
        // hands a bounded queue to its workers and reschedules what did
        // not fit by distance; submitted whole, the light jobs of every
        // unlit column at once — each carrying a 3x3 region snapshot —
        // grew with the render distance and outlived the columns they
        // were queued for (#3629). What stays in `dirty_light` is asked
        // for again, from the current centre, as capacity frees.
        if !world.dirty_light.is_empty() {
            let room = (workers * 4 * scale).saturating_sub(self.lighting.len());
            {
                let ranges = self.ranges();
                for &(x, z) in world.dirty_light.iter() {
                    // A remote column kept after a forget has no light until it
                    // is sent again. Nearby bulk edits can still queue it here.
                    if !world.chunks.contains_key(&(x, z))
                        || (self.remote && !self.lit.contains(&(x, z)))
                    {
                        gone.push((x, z));
                    } else if room > 0
                        && self.light_region_ready(world, x, z)
                        && self.lighting_of(world, x, z) != light_four::Lighting::Held
                    {
                        light.push((ranges.job_priority(x, z), x, z));
                    }
                }
            }
            for key in gone.drain(..) {
                world.dirty_light.remove(&key);
            }
            if room > 0 && !light.is_empty() {
                nearest_first(&mut light, room);
                let full = self.lighting.len() + room;
                for (_, x, z) in light.drain(..) {
                    let lighting = self.lighting_of(world, x, z);
                    // The room is in columns. What finds none stays in `dirty_light`, and so does
                    // all that is ranked after it.
                    if !lighting.fits(full - self.lighting.len()) {
                        break;
                    }
                    if lighting == light_four::Lighting::Four {
                        self.light_four(world, x, z);
                        continue;
                    }
                    let Some(region) = self.light_region::<3>(world, x, z) else {
                        continue;
                    };
                    world.dirty_light.remove(&(x, z));
                    if self.own.is_some()
                        && (-1..=1).any(|dz| {
                            (-1..=1).any(|dx| !world.chunks.contains_key(&(x + dx, z + dz)))
                        })
                    {
                        world.seam_light.insert((x, z));
                    }
                    self.sequence += 1;
                    self.lighting.insert((x, z), self.sequence);
                    self.light_snapshots
                        .insert((x, z), self.light_edit_sequence);
                    self.submit(
                        Some((x, z)),
                        1,
                        Job::Light(x, z, region, self.sequence, self.sky_light),
                    );
                }
            }
        }
        hz_laps.lap("st_light");
        // A server draws nothing: its sections are never meshed.
        if !self.mesh {
            world.dirty_sections.clear();
            world.immediate_sections.clear();
            self.cover_current = false;
            self.light_scratch = light;
            self.gone_scratch = gone;
            self.mesh_candidates_scratch = candidates;
            return (uploads, removed);
        }
        // Meshing once the column and its neighbours are lit, and the column
        // is within the render distance (`in_view_distance`, the columns
        // vanilla draws). Sections set aside past it come back
        // when the player moves: a column that loads with its light gets no
        // other request (#228).
        let area = (self.center, self.radius, self.forced.len());
        if self.waiting_area != area {
            self.waiting_area = area;
            if !self.waiting.is_empty() {
                let ranges = Ranges {
                    center: self.center,
                    radius: self.radius,
                    extra: &self.extra,
                    forced: &self.forced,
                    cover: ExtraCover::current(&self.cover, &self.extra, self.cover_current),
                    forced_cover: self.forced_cover.as_ref().filter(|_| self.cover_current),
                    band: self.band.as_ref(),
                    alias: &self.alias,
                };
                self.waiting.retain(|&(x, z), sections| {
                    let back = ranges.in_view(x, z);
                    if back {
                        world.dirty_sections.insert_column_mask((x, z), *sections);
                    }
                    !back
                });
            }
        }
        hz_laps.lap("st_waiting");
        self.distant_detail
            .requeue_near(self.center, &self.alias, world);
        self.distant_light
            .requeue_near(self.center, &self.alias, world);
        // Nearest first, and only as many sections as the workers can chew.
        // Every ready column used to be submitted at once, so at a wide
        // render distance the queue — and `meshing`, and each job's 3x3
        // region snapshot — grew with the number of loaded columns and the
        // jobs went stale long before a worker reached them (#3629). What
        // stays dirty is asked for again, from the current centre, as
        // capacity frees; `requeue` then has a small queue to keep close.
        // Meshes waiting for upload count too: when uploads fall behind (a
        // low frame rate at a wide distance), meshing on held gigabytes of
        // them until the system swapped.
        const MESHES_PER_WORKER: usize = 32;
        const REFILL_LIMIT: usize = 4 * MESHES_PER_WORKER;
        let usual = workers * MESHES_PER_WORKER;
        let held = self.meshing.len() + self.upload_backlog;
        let mut room = usual.saturating_sub(held);
        // A single worker can finish 32 cheap meshes long before the next
        // frame (#25102). When the last batch drained, allow up to a normal
        // four-worker batch. Budget half a frame per worker, at most 8 ms.
        // Check the queue too, since a replaced job can still be waiting.
        if self.remote
            && usual < REFILL_LIMIT
            && held == 0
            && !world.dirty_sections.is_empty()
            && let Some(gap) = gap
            && let Some(cost) = job_stats::ewma_nanos(5).filter(|&n| n > 0)
            && self
                .shared
                .queue
                .try_lock()
                .is_ok_and(|q| q.pending.is_empty())
        {
            let budget = (gap.as_nanos() / 2).min(8_000_000) as u64;
            let fit = budget * workers as u64 / cost;
            room = room.max(fit.min(REFILL_LIMIT as u64) as usize);
        }
        // Column by column: skip scanning dirty columns entirely when no mesh
        // room is available or nothing is dirty.
        if room > 0 && !world.dirty_sections.is_empty() {
            let ranges = Ranges {
                center: self.center,
                radius: self.radius,
                extra: &self.extra,
                forced: &self.forced,
                cover: ExtraCover::current(&self.cover, &self.extra, self.cover_current),
                forced_cover: self.forced_cover.as_ref().filter(|_| self.cover_current),
                band: self.band.as_ref(),
                alias: &self.alias,
            };
            let ready = self.lit.mesh_ready(&self.lighting, world.chunks.alias());
            world.dirty_sections.retain_masks(|(x, z), sections| {
                if !world.chunks.contains_key(&(x, z)) {
                    return false;
                }
                if !ranges.in_view(x, z) {
                    *self.waiting.entry((x, z)).or_default() |= sections;
                    return false;
                }
                // A neighbour being lit dirties this column again when its light
                // job finishes (new chunks relight their eight neighbours), so
                // wait for it rather than mesh once per neighbour. Columns still
                // in `dirty_light` here can't be lit yet (a neighbour of theirs is
                // missing): waiting for them could last until the player comes
                // back.
                // Block edits may also have deferred light changes (relight_arrivals).
                if !self.light_backlog.holds((x, z)) && ready((x, z)) {
                    candidates.push((ranges.priority(x, z), x, z, sections));
                }
                // Only submission consumes a ready column's dirty sections.
                true
            });
        }
        hz_laps.lap("st_candidates");
        let edge_since = if room > 0 || world.dirty_sections.is_empty() {
            self.edge_since.take()
        } else {
            None
        };
        if room > 0 && !candidates.is_empty() {
            // Crossing a chunk boundary uncovers a whole strip of columns at once.
            // Spread the initial snapshots and the resulting worker completions, not
            // the packets: edits, near terrain, joining and teleports stay unpaced.
            // Only the scratch list is shortened; the rest stay dirty and are
            // re-ranked from the current centre next frame, just like a full queue.
            if self.remote
                && candidates.len() > 1
                && self.radius >= 6
                && self.meshed.len() >= (self.radius as usize).saturating_pow(2).saturating_mul(2)
                && let Some(gap) = gap
            {
                let start = edge_since.unwrap_or(now);
                let limit =
                    edge_wave_limit(candidates.len(), gap, now.saturating_duration_since(start));
                if limit < candidates.len()
                    && candidates.iter().all(|&(_, x, z, _)| {
                        !in_view_distance(self.center, self.radius - 3, x, z)
                            && !self.meshed.contains(&(x, z))
                    })
                {
                    nearest_first(&mut candidates, limit);
                    self.edge_since = Some(start);
                }
            }
            let settings = self.mesh_settings();
            // Made before the queue's lock is taken, and pushed under it together: a worker
            // choosing its next job asks every source's queue (`Jobs::next`), so ranking the
            // columns and building their regions under this lock held every worker that
            // finished a job meanwhile, whatever it would have run next.
            let mut batch = std::mem::take(&mut self.mesh_jobs_scratch);
            // Mod section geometry draws into even an all-air section's mesh
            // (`Mesher::mesh_reusing`), so its sections still go to a worker;
            // without it an all-air section's mesh is the empty one resolved
            // inline by `submit_mesh_candidates`.
            let skip_all_air = !self
                .shared
                .context
                .read()
                .unwrap()
                .tables
                .has_section_geometry();
            self.deferral
                .seen_first(&mut candidates, room, &self.meshed, world);
            // `self.meshing.len()` is the in-flight job proxy for admission: a
            // resubmitted section replaces its pending job but keeps one
            // `meshing` entry, so this is a section count, not a job count.
            let mut cancelled = SmallVec::<[u64; 8]>::new();
            let (submitted, resolved) = submit_mesh_candidates(
                world,
                &mut candidates,
                room,
                self.workers,
                self.meshing.len(),
                &settings,
                &mut self.meshed,
                &mut self.deferral,
                &mut self.meshing,
                |seq| cancelled.push(seq),
                skip_all_air,
                &mut self.compile_started,
                &mut uploads,
                &mut self.sequence,
                &mut self.order,
                &mut self.split_mesh_region,
                &mut batch,
            );
            self.meshed_total += resolved as u64;
            for job in &mut batch {
                if let Job::Mesh(x, _, z, .., settings) = &mut job.job {
                    settings.distant =
                        self.distant_detail
                            .assign(self.center, &self.alias, (*x, *z));
                    settings.flat_light =
                        self.distant_light
                            .assign(self.center, &self.alias, (*x, *z));
                }
            }
            self.restore_mesh_priority = lower_extra_mesh_priority(&mut batch, usual);
            if !batch.is_empty() || !cancelled.is_empty() {
                let mut queue = self.shared.queue.lock().unwrap();
                if !cancelled.is_empty() {
                    queue.cancelled_meshes.extend(cancelled);
                }
                queue.pending.extend(batch.drain(..));
            }
            self.mesh_jobs_scratch = batch;
            candidates.clear();
            if submitted > 1 {
                self.jobs.notify_all();
            } else if submitted == 1 {
                self.jobs.notify();
            }
        }
        self.split_mesh_region
            .take_if(|((x, z), _)| world.dirty_sections.column(*x, *z).is_empty());
        self.cover_current = false;
        self.light_scratch = light;
        self.gone_scratch = gone;
        self.mesh_candidates_scratch = candidates;
        (uploads, removed)
    }
    /// Generation, closest first, up to `capacity` jobs in flight.
    pub(super) fn schedule_generation(&mut self, world: &World, capacity: usize) {
        self.generation_scan
            .set_shared(self.own.is_some() || self.lent.is_some());
        let input = GenerationInputs {
            ranges: Ranges {
                center: self.center,
                radius: self.radius,
                extra: &self.extra,
                forced: &self.forced,
                cover: ExtraCover::current(&self.cover, &self.extra, self.cover_current),
                forced_cover: self.forced_cover.as_ref().filter(|_| self.cover_current),
                band: self.band.as_ref(),
                alias: &self.alias,
            },
            world,
            generating: &self.generating,
            failed: &self.failed,
            protos: &self.protos,
            finishing: &self.finishing,
            decorates: self.decorates,
            remote: self.remote,
            lent: self.lent.as_deref(),
            // Only while it keeps to its own ground: a streamer given every chunk again asks for them all.
            foreign: Some(&self.foreign).filter(|f| self.own.is_some() && !f.is_empty()),
        };
        if let Some(wanted) = self.generation_scan.candidates(input, capacity) {
            for (_, x, z) in wanted {
                self.generating.insert((x, z));
                let read = self.read_under(x, z);
                self.submit(Some((x, z)), 0, Job::Generate(x, z, read));
            }
        }
    }
    /// Relight block edits on lit chunks in place (vanilla's incremental light
    /// engine) instead of recomputing the 3x3 chunks around each edit: all of
    /// them, and those a client had left over.
    pub(super) fn relight_edits(&mut self, world: &mut World) {
        let mut positions = self.light_backlog.take();
        positions.extend(self.take_edits(world));
        self.relight_positions(world, &positions);
    }
    /// The positions edited since the last relight, taken: a big batch hands most
    /// of them to the workers.
    pub(super) fn take_edits(&mut self, world: &mut World) -> Vec<(i32, i32, i32)> {
        let positions: Vec<_> = std::mem::take(&mut world.light_edits)
            .iter()
            .filter(|(_, old, new)| self.light_tables.differs(*old, *new))
            .map(|(p, _, _)| *p)
            .collect();
        if positions.len() > INLINE_RELIGHT_MAX {
            self.relight_on_workers(world, positions)
        } else {
            positions
        }
    }
    pub(super) fn relight_positions(&mut self, world: &mut World, positions: &[(i32, i32, i32)]) {
        if positions.is_empty() {
            return;
        }
        // A region's world holds its own chunks and no others: light an edit sent towards a chunk it lacks is
        // worked out again when that chunk is in the world ([`World::seam_light`]).
        if self.own.is_some() {
            for p in positions {
                let (cx, cz) = (p.0 >> 4, p.2 >> 4);
                let beside_gap = (-1..=1)
                    .any(|dz| (-1..=1).any(|dx| !world.chunks.contains_key(&(cx + dx, cz + dz))));
                if beside_gap {
                    world.seam_light.insert((cx, cz));
                }
            }
        }
        let mut changed = LightChanges::default();
        crate::light::relight(
            &mut world.chunks,
            &self.light_tables,
            self.sky_light,
            positions,
            false,
            &mut changed,
        );
        Self::mark_light_changes(world, &changed);
        Self::relight_beside_unlit(world, &changed);
        if !self.light_snapshots.is_empty() {
            for &p in positions {
                self.light_edit_sequence += 1;
                self.light_log.push((self.light_edit_sequence, p));
            }
        }
    }
    /// Hands a big batch of edits (a `/fill` arriving block by block) to the
    /// workers: the columns they touch and their neighbours get full light
    /// jobs, as `World::edit_runs` does, instead of relighting every changed
    /// cell in the frame (clearing a 64x64x16 volume in the air relit the
    /// sky below it: 43 ms of one frame). The sections wait for those jobs
    /// before they are meshed again. Returns the edits left to light in the
    /// frame: those in columns that can't be lit whole yet (the edge of the
    /// loaded area).
    pub(super) fn relight_on_workers(
        &self,
        world: &mut World,
        positions: Vec<(i32, i32, i32)>,
    ) -> Vec<(i32, i32, i32)> {
        let (columns, inline) = whole_relight_columns(positions, |x, z| {
            self.lit.contains(&(x, z)) && self.light_region_ready(world, x, z)
        });
        world.dirty_light.extend(columns);
        inline
    }
    /// A column whose light an edit changed beside a column not lit yet gets
    /// a full light job ([`crate::light::beside_unlit`]).
    pub(super) fn relight_beside_unlit(world: &mut World, changed: &LightChanges) {
        let columns = crate::light::beside_unlit(changed, |x, z| {
            world.chunks.get(&(x, z)).is_some_and(|c| !c.lit)
        });
        world.dirty_light.extend(columns);
    }
    /// Sections whose meshes sample a changed light value (faces and corners
    /// read light from neighbouring blocks). Every column whose stored light
    /// changed is saved again (`ChunkHolder.sectionLightChanged` marks the
    /// chunk unsaved): an edit's light reaches up to 15 blocks into columns
    /// the edit itself did not mark, which may already have been saved.
    /// Queued directly, not through `World::mark_dirty`: a light spread can
    /// reach a column with no resident data, and the save pass skips those.
    pub(super) fn mark_light_changes(world: &mut World, changed: &LightChanges) {
        world.light_changed_near_ghosts(changed.sections());
        for (x, sy, z) in changed.sections() {
            world.modified.insert((x, z));
            if let Some(log) = &mut world.light_log {
                log.entry((x, z)).or_default().insert(sy as usize);
            }
        }
        changed.dirty_sections(|section| {
            world.dirty_sections.insert(section);
        });
    }
    pub(super) fn ranges(&self) -> Ranges<'_> {
        Ranges {
            center: self.center,
            radius: self.radius,
            extra: &self.extra,
            forced: &self.forced,
            cover: ExtraCover::current(&self.cover, &self.extra, self.cover_current),
            forced_cover: self.forced_cover.as_ref().filter(|_| self.cover_current),
            band: self.band.as_ref(),
            alias: &self.alias,
        }
    }
    pub(super) fn near_finished(&self, x: i32, z: i32, reach: i32) -> bool {
        self.ranges().near_finished(x, z, reach)
    }

    /// What holds up the columns `keys`, for a task that stopped advancing:
    /// how many are not loaded, loaded but unlit with a light job in flight,
    /// and unlit with none (those whose neighbours are all loaded are queued
    /// for light again).
    pub fn unstick_light(&mut self, world: &mut World, keys: &[(i32, i32)]) -> [usize; 3] {
        let mut counts = [0; 3];
        for &key in keys {
            if !world.chunks.contains_key(&key) {
                counts[0] += 1;
            } else if self.lit.contains(&key) {
            } else if self.lighting.contains_key(&key) {
                counts[1] += 1;
            } else {
                counts[2] += 1;
                if self.light_region::<3>(world, key.0, key.1).is_some()
                    || (-1..=1).any(|dz| {
                        (-1..=1).any(|dx| self.viewing.contains(&(key.0 + dx, key.1 + dz)))
                    })
                {
                    world.dirty_light.insert(key);
                }
            }
        }
        counts
    }
}

/// What `keep_unchanged_sections` found changed.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Resent {
    /// Any section's blocks changed (in a way light or the mesher sees).
    pub(super) blocks: bool,
    /// The sections whose blocks did not change but whose biomes did.
    pub(super) biomes: Vec<usize>,
    /// The sections whose blocks did not change but whose light the packet changes.
    pub(super) light: Vec<usize>,
}
/// `new`, a resident column `old` sent again, takes `old`'s sections whose
/// blocks it holds unchanged, with `new`'s biomes and light; the sections whose blocks
/// changed keep `old`'s light (until lit again) and their cells' classes go in
/// `cells`.
pub(super) fn keep_unchanged_sections(
    old: &Chunk,
    new: &mut Chunk,
    cells: &mut crate::light::LightChanges,
) -> Resent {
    let (mut a, mut b) = (Box::new([0u32; 4096]), Box::new([0u32; 4096]));
    let mut out = Resent::default();
    let (x, z) = (new.x, new.z);
    for s in 0..new.sections.len().min(old.sections.len()) {
        // (sections stored alike hold the same blocks: most of a column sent again, found without unpacking)
        let same = old.sections[s].blocks.same_storage(&new.sections[s].blocks) || {
            old.sections[s].unpack(&mut a);
            new.sections[s].unpack(&mut b);
            let classes = crate::light::LightChanges::classes_differing(&a, &b);
            if classes != 0 {
                cells.add((x, s as i32, z), classes);
            }
            classes == 0
        };
        if !same {
            out.blocks = true;
            continue;
        }
        let biomes = new.sections[s].biomes.clone();
        let changed = !same_values(&old.sections[s].biomes, &biomes);
        let light = (!same_light(&old.sections[s].light, &new.sections[s].light))
            .then(|| new.sections[s].light.clone());
        new.sections[s] = old.sections[s].clone();
        if changed {
            Arc::make_mut(&mut new.sections[s]).biomes = biomes;
            out.biomes.push(s);
        }
        if let Some(light) = light {
            Arc::make_mut(&mut new.sections[s]).light = light;
            out.light.push(s);
        }
    }
    out
}
/// Takes the server's new `chunk` over the resident column `old`: the sections
/// whose blocks did not change keep `old`'s (with `chunk`'s biomes and light),
/// and the sections whose blocks changed remesh. `relight` says the packet's
/// light is from before the server's relight (a Horizon server's bulk edit), so
/// the column and its neighbours are lit here; another server's packet already
/// carries the light vanilla applies, so no light job is queued for it.
pub(super) fn take_resent_column(
    world: &mut World,
    key: (i32, i32),
    old: &Chunk,
    mut chunk: Chunk,
    relight: bool,
) {
    // The cells whose blocks changed, by section: they remesh with the neighbours within a block of them (as
    // vanilla's `setBlocksDirty`), not every section round each section changed (which, for the few blocks a
    // section often changes in a bulk edit, is mostly sections that did not).
    let mut cells = crate::light::LightChanges::default();
    cells.keyed(world.layout());
    let kept = keep_unchanged_sections(old, &mut chunk, &mut cells);
    chunk.light_loaded = old.light_loaded;
    chunk.lit = true;
    world.chunks.insert(key, Arc::new(chunk));
    world.revision = world.revision.wrapping_add(1);
    // A section with new biomes and the same blocks remeshes now (its tint), with its neighbours, whose tint
    // blends across the border: above and below too, as a block's tint can sample the biome quart of the
    // section next to it (`BiomeManager.getBiome`'s zoom reaches a quart beyond the block).
    Streaming::light_updated(world, key.0, key.1, &kept.biomes);
    // A section with the same blocks and new light takes the packet's light (vanilla's
    // `handleLevelChunkWithLight` always applies it) and remeshes as a light update would.
    Streaming::light_updated(world, key.0, key.1, &kept.light);
    if !kept.blocks {
        return;
    }
    if relight {
        for dz in -1..=1 {
            for dx in -1..=1 {
                world
                    .dirty_light
                    .insert(world.chunks.canonical((key.0 + dx, key.1 + dz)));
            }
        }
    }
    cells.dirty_sections(|section| {
        world.dirty_sections.insert(section);
    });
}

/// Whether two sections' packed light (4,096 cells) holds the same values.
pub(super) fn same_light(a: &crate::chunk::Light, b: &crate::chunk::Light) -> bool {
    a.same_as(b)
}
/// Whether two biome containers hold the same values: 64 quart cells through 26.3, or a biome
/// per block (4,096 cells) from a 26.4 server. Containers of different resolutions differ.
pub(super) fn same_values(
    a: &horizon_core::paletted::PalettedContainer,
    b: &horizon_core::paletted::PalettedContainer,
) -> bool {
    // (a one-value container stores nothing, so two of different resolutions would look alike)
    let cells = a.strategy().entries();
    if cells != b.strategy().entries() {
        return false;
    }
    if a.same_storage(b) {
        return true;
    }
    let (mut x, mut y) = (Box::new([0u32; 4096]), Box::new([0u32; 4096]));
    a.unpack(&mut x[..cells]);
    b.unpack(&mut y[..cells]);
    x[..cells] == y[..cells]
}

/// The most changed blocks one frame relights itself (`Streaming::relight_edits`): a 16^3
/// section's worth. Past it, the columns are lit again whole on the workers.
pub(super) const INLINE_RELIGHT_MAX: usize = 4096;

/// The slowest rate `Streaming::update` comes at while the game keeps up, which
/// the generation, decoration and light jobs kept in flight per worker are
/// sized for: a server updates each level once a tick (`MinecraftServer`'s
/// 50 ms), and more often while `pump_chunks` fills the tick's slack (each time
/// a job finishes, 5 ms apart at most); a window updates once a frame.
pub(super) const UPDATE_PERIOD: std::time::Duration = std::time::Duration::from_millis(50);

/// Whether a mesh job may be admitted for the current in-flight work: cold
/// (no mesh timing estimate yet) and an empty workload (no job in flight yet,
/// so an oversized first job always runs) admit, otherwise the in-flight jobs
/// plus this candidate may take at most half a 20 Hz tick per worker (25 ms
/// each) before more is queued.
pub(super) fn mesh_admission_fits(in_flight: usize, estimate: Option<u64>, workers: usize) -> bool {
    let Some(estimate) = estimate else {
        return true;
    };
    if in_flight == 0 {
        return true;
    }
    ((in_flight as u128) + 1).saturating_mul(estimate as u128)
        <= (workers as u128).saturating_mul(25_000_000)
}

/// The most update periods' worth of jobs one update keeps in flight
/// (`in_flight_scale`). Ticks up to 400 ms (2.5 a second; the spread bench of
/// #11755 warmed up at 195 ms) keep their workers fed, and the update after a
/// long stall (an autosave, a level that was not ticked) queues no more than
/// eight times the usual jobs. A job holds little beside what the area keeps
/// anyway: a generation its column, until its proto chunk comes back for
/// `protos`; a decoration the nine proto chunks it takes out of `protos`, moved,
/// not copied; a light job its 3x3 snapshot of shared columns (one the world
/// changes meanwhile is copied, its sections only as they change), then its
/// column's light layers, 100 KiB at most.
pub(super) const MAX_IN_FLIGHT_SCALE: usize = 8;

/// How many update periods' worth of generation, decoration and light jobs to
/// keep in flight after `gap` since the previous update: whole periods, rounded,
/// from 1 to [`MAX_IN_FLIGHT_SCALE`]. Updates up to half a period late keep the
/// usual caps.
pub(super) fn in_flight_scale(gap: std::time::Duration, period: std::time::Duration) -> usize {
    let period = period.as_nanos().max(1);
    let periods = (gap.as_nanos() + period / 2) / period;
    periods.clamp(1, MAX_IN_FLIGHT_SCALE as u128) as usize
}

/// Share the ready edge over at most six milliseconds. Long frames drain
/// everything, as does the first update at the deadline even under continuous
/// arrivals. A wave always makes progress, including on a sub-microsecond gap.
pub(super) fn edge_wave_limit(
    ready: usize,
    gap: std::time::Duration,
    age: std::time::Duration,
) -> usize {
    let left = std::time::Duration::from_millis(6).saturating_sub(age);
    let frames = (left.as_micros() / gap.as_micros().max(1)).clamp(1, 12) as usize;
    ready.div_ceil(frames)
}

/// Splits edits at `positions` into the columns to light again whole and the
/// edits to relight in place. An edited column is lit whole with its
/// neighbours (light reaches 15 blocks, never past the next column) when all
/// nine are `ready` to be lit whole; otherwise its edits stay in place.
pub(super) fn whole_relight_columns(
    positions: Vec<(i32, i32, i32)>,
    ready: impl Fn(i32, i32) -> bool,
) -> (FxHashSet<(i32, i32)>, Vec<(i32, i32, i32)>) {
    let around =
        |(x, z): (i32, i32)| (-1..=1).flat_map(move |dz| (-1..=1).map(move |dx| (x + dx, z + dz)));
    let touched: FxHashSet<(i32, i32)> = positions
        .iter()
        .map(|&(x, _, z)| (x >> 4, z >> 4))
        .collect();
    let whole: FxHashSet<(i32, i32)> = touched
        .into_iter()
        .filter(|&column| around(column).all(|(x, z)| ready(x, z)))
        .collect();
    let columns = whole.iter().flat_map(|&column| around(column)).collect();
    let inline = positions
        .into_iter()
        .filter(|&(x, _, z)| !whole.contains(&(x >> 4, z >> 4)))
        .collect();
    (columns, inline)
}

/// Drops the pending sections (`meshing`, `compile_started`, `waiting`) of
/// the `gone` columns: one pass over each store when that is cheaper than a
/// lookup per section of every column (a far teleport at render distance 32
/// forgets ~3,700 columns, 1.7 ms of lookups), else by key.
pub(super) fn forget_pending_sections(
    meshing: &mut FxHashMap<(i32, i32, i32), u64>,
    compile_started: &mut SectionMap<u64>,
    waiting: &mut FxHashMap<(i32, i32), SectionMask>,
    gone: &FxHashSet<(i32, i32)>,
    sections: i32,
    mut cancel: impl FnMut(u64),
) {
    // One pass over a store, or a lookup in it for each key: whichever is shorter.
    if gone.len().saturating_mul(sections.max(0) as usize) > meshing.len() {
        meshing.retain(|&(x, _, z), seq| {
            let keep = !gone.contains(&(x, z));
            if !keep {
                cancel(*seq);
            }
            keep
        });
    } else {
        for &(x, z) in gone {
            for sy in 0..sections {
                if let Some(seq) = meshing.remove(&(x, sy, z)) {
                    cancel(seq);
                }
            }
        }
    }
    if gone.len() > compile_started.column_count() + waiting.len() {
        compile_started.retain_columns(|column| !gone.contains(&column));
        waiting.retain(|key, _| !gone.contains(key));
    } else {
        for &column in gone {
            compile_started.remove_column(column);
            waiting.remove(&column);
        }
    }
}

/// What a finished decoration region puts back: `(key, proto)` for every
/// region proto chunk that holds a column, and the keys whose generation
/// failed. A failed proto chunk (`ChunkGenerator::generated`) never goes back
/// into the map, so it can be neither finished (the empty column of a failed
/// generation) nor saved. The region around one was not decorated —
/// `ChunkGenerator::decorate` leaves it alone when one is missing — so its
/// centre is not marked decorated either, and the column is asked for again.
pub(super) fn keep_decorated(
    region: [Proto; 9],
    center: (i32, i32),
    finals: &[usize],
    generated: &dyn Fn(&Proto) -> bool,
) -> (Vec<((i32, i32), Proto)>, Vec<(i32, i32)>) {
    let mut kept = Vec::new();
    let mut failed = Vec::new();
    for (i, proto) in region.into_iter().enumerate() {
        // A final chunk keeps its own chunk: only what decoration wrote into it
        // goes there.
        if finals.contains(&i) {
            continue;
        }
        let key = (center.0 + (i % 3) as i32 - 1, center.1 + (i / 3) as i32 - 1);
        if generated(&proto) {
            kept.push((key, proto));
        } else {
            failed.push(key);
        }
    }
    (kept, failed)
}

/// Whether a failed generation stops the forced load at `(x, z)`: its own, or
/// one the column needs before it can tick. Finishing needs the 3x3 around it
/// decorated, and a decorated neighbour needs its own 3x3 generated, so with
/// decoration a failure two chunks out stops the column too. Only the sweep
/// clears a failure mark, and the load barrier runs no sweep: waiting again
/// would never end.
pub(super) fn blocked_by_a_failed_generation(
    failed: &FxHashSet<(i32, i32)>,
    world: &World,
    decorates: bool,
    x: i32,
    z: i32,
) -> bool {
    let reach = if decorates { 2 } else { 1 };
    failed.iter().any(|&(fx, fz)| {
        (fx - x).abs().max((fz - z).abs()) <= reach && !world.chunks.contains_key(&(fx, fz))
    })
}

/// Whether a failed generation stops a missing column within `reach` of `(x, z)`.
pub(super) fn area_blocked_by_a_failed_generation(
    failed: &FxHashSet<(i32, i32)>,
    world: &World,
    decorates: bool,
    (x, z): (i32, i32),
    reach: i32,
) -> bool {
    !failed.is_empty()
        && (z - reach..=z + reach).any(|z| {
            (x - reach..=x + reach).any(|x| {
                !world.chunks.contains_key(&(x, z))
                    && blocked_by_a_failed_generation(failed, world, decorates, x, z)
            })
        })
}

/// Orders dirty section indices of a column so the visible surface section
/// (highest non-air section) and its immediate neighbours mesh first, before
/// deep underground caves and empty sky sections. Returns how many indices were
/// written into `out`.
pub(super) fn order_column_sections(
    sections: SectionMask,
    center: Option<&Chunk>,
    air: u32,
    out: &mut [i32; SectionMask::CAPACITY],
) -> usize {
    let mut count = 0usize;
    for sy in sections.iter() {
        out[count] = sy as i32;
        count += 1;
    }
    if count > 1
        && let Some(chunk) = center
        && let Some(surface) = chunk.sections.iter().rposition(|s| !s.is_uniform(air))
    {
        let surface = surface as i32;
        out[..count].sort_unstable_by_key(|&sy| ((sy - surface).abs(), sy));
    }
    count
}

/// The mod block entity data of the 3x3 columns around (`x`, `z`), snapshotted for a mesh job
/// (`BlockAndTintGetter::model_data`); empty when neither a section geometry renderer nor a
/// custom tint source is registered, so a world without one pays nothing per job. The reserved
/// saved-compound keys (`id`, `x`, `y`, `z`, `Items`) are left out, as the fields contract
/// states, even when a server update tag carried them into the stored compound.
pub(super) fn model_data_snapshot(world: &World, x: i32, z: i32) -> Arc<ModelData> {
    if (!crate::mesher::has_section_geometry() && !crate::mesher::has_custom_block_tint_sources())
        || !world.block_entities.has_mods()
    {
        return Arc::from([]);
    }
    let mut out = Vec::new();
    for dz in -1..=1 {
        for dx in -1..=1 {
            for pos in world.block_entities.mods_in((x + dx, z + dz)) {
                if let Some(BlockEntity::Mod(entity)) = world.block_entities.get(pos) {
                    let mut nbt = entity.nbt.clone();
                    for key in ["id", "x", "y", "z", "Items"] {
                        nbt.remove(&horizon_core::nbt::JavaString::from(key));
                    }
                    out.push(([pos.0, pos.1, pos.2], Arc::new(nbt)));
                }
            }
        }
    }
    out.into()
}

/// Makes the mesh jobs of up to `room` dirty sections from the nearest
/// candidate columns, into `jobs` for the caller to queue: none of it needs the
/// queue's lock. Enforces the section budget inside each column's section loop
/// and re-marks any unsubmitted sections dirty so no section is lost after
/// `take_column`. Returns how many jobs it made and how many sections it
/// resolved inline.
///
/// A section whose centre column section is uniform air gets the mesh a
/// worker would send for it — the empty [`SectionMesh::default`] the mesher
/// returns for uniform air — without a job, when `skip_all_air` (the caller
/// clears it when mod section geometry could add quads to that mesh). The
/// empty mesh is appended to `uploads` like a finished job's: uploading it
/// is what releases a section's previously uploaded mesh, so a section that
/// became all-air loses its stale geometry instead of keeping it. Resolving
/// also takes the section out of `meshing` (a queued job is then skipped, and
/// an already-running job's result is dropped) and records its
/// compile start, as a finished job's acceptance does. Resolved sections
/// spend none of `room`: no worker slot, queue lock or wake-up is spent on a
/// mesh that draws nothing (#17408).
pub(super) fn submit_mesh_candidates(
    world: &mut World,
    candidates: &mut Vec<(i64, i32, i32, SectionMask)>,
    room: usize,
    workers: usize,
    in_flight_jobs: usize,
    settings: &MeshSettings,
    meshed: &mut FxHashSet<(i32, i32)>,
    deferral: &mut deferred::Deferral,
    meshing: &mut FxHashMap<(i32, i32, i32), u64>,
    mut cancel: impl FnMut(u64),
    skip_all_air: bool,
    compile_started: &mut SectionMap<u64>,
    uploads: &mut Vec<((i32, i32, i32), SectionMesh)>,
    sequence: &mut u64,
    order: &mut u64,
    split_region: &mut Option<((i32, i32), Arc<DrawnRegion>)>,
    jobs: &mut Vec<Queued>,
) -> (usize, usize) {
    if room == 0 || candidates.is_empty() {
        return (0, 0);
    }
    // `room` is a section budget, while `candidates` holds columns (each
    // up to 24 sections). Bound selection to at most `room` columns, then
    // stop submitting once `remaining` sections are filled so we never
    // queue thousands of sections and pin hundreds of 3x3 `Region` snapshots
    // in a single frame.
    nearest_first(candidates, room);
    let air = world.air.0;
    let mut remaining = room;
    let mut submitted = 0usize;
    let mut resolved = 0usize;
    let mut in_flight = in_flight_jobs;
    let mut order_buf = [0i32; SectionMask::CAPACITY];
    for &(dist, x, z, sections) in &*candidates {
        if remaining == 0 {
            break;
        }
        let region = split_region
            .take_if(|(column, _)| *column == (x, z))
            .map(|(_, region)| region)
            .filter(|region| region.still_current(world, x, z));
        let Some(region) = region.or_else(|| Streaming::region(world, x, z)) else {
            continue;
        };
        let model_data = model_data_snapshot(world, x, z);
        world.dirty_sections.take_column(x, z);
        let count = order_column_sections(sections, region.stored_center(), air, &mut order_buf);
        if count == 0 {
            continue;
        }
        // The centre sections a worker would mesh in full: uniform air is
        // resolved below instead, so it neither spends `room` nor keeps the
        // column from counting as meshed once the rest is submitted.
        let center = region.stored_center();
        let bottom = world.bottom_y();
        let is_air = |sy: i32| {
            skip_all_air
                && !region.has_ghosts_at(bottom + sy * 16)
                && center.is_some_and(|c| {
                    c.sections
                        .get(sy as usize)
                        .is_some_and(|s| s.is_uniform(air))
                })
        };
        let job_count = order_buf[..count].iter().filter(|&&sy| !is_air(sy)).count();
        let all_fit = job_count <= remaining;
        let first = !meshed.contains(&(x, z));
        let bias = if first { 2 } else { 0 };
        let priority = dist * 4 + bias;
        let mut leftover = SectionMask::EMPTY;
        let mut gated = false;
        for &sy in &order_buf[..count] {
            if gated {
                leftover.insert(sy as usize);
                continue;
            }
            if is_air(sy) {
                if let Some(seq) = meshing.remove(&(x, sy, z)) {
                    cancel(seq);
                    in_flight = in_flight.saturating_sub(1);
                }
                *sequence += 1;
                compile_started.insert((x, sy, z), *sequence);
                uploads.push(((x, sy, z), SectionMesh::default()));
                resolved += 1;
                continue;
            }
            if remaining == 0 {
                leftover.insert(sy as usize);
                continue;
            }
            if !mesh_admission_fits(in_flight + submitted, job_stats::ewma_nanos(5), workers) {
                gated = true;
                leftover.insert(sy as usize);
                continue;
            }
            *sequence += 1;
            *order += 1;
            if let Some(seq) = meshing.insert((x, sy, z), *sequence) {
                cancel(seq);
            }
            jobs.push(Queued {
                priority,
                at: Some((x, z)),
                bias,
                order: *order,
                job: Job::Mesh(
                    x,
                    sy,
                    z,
                    region.clone(),
                    model_data.clone(),
                    *sequence,
                    MeshSettings {
                        defer: deferral.job(x, sy, z),
                        ..settings.clone()
                    },
                ),
            });
            submitted += 1;
            remaining -= 1;
        }
        if all_fit && !gated {
            meshed.insert((x, z));
        }
        if !leftover.is_empty() {
            world.dirty_sections.insert_column_mask((x, z), leftover);
            if region.has_ghosts() {
                *split_region = Some(((x, z), region));
            }
        }
        if gated {
            break;
        }
    }
    (submitted, resolved)
}

/// Drop unsaved far proto chunks and clear their `decorated` markers when they
/// are neither finishing nor resident, returning those that must be saved first.
pub(super) fn drop_unsaved_protos(
    far: Vec<(i32, i32)>,
    written: &mut FxHashSet<(i32, i32)>,
    protos: &mut FxHashMap<(i32, i32), Option<Proto>>,
    light_views: &mut FxHashMap<(i32, i32), Arc<Chunk>>,
    decorated: &mut FxHashSet<(i32, i32)>,
    finishing: &FxHashSet<(i32, i32)>,
    world: &World,
) -> Vec<(i32, i32)> {
    let mut to_save = Vec::new();
    for key in far {
        if written.remove(&key) {
            to_save.push(key);
        } else {
            protos.remove(&key);
            light_views.remove(&key);
            if !finishing.contains(&key) && !world.chunks.contains_key(&key) {
                decorated.remove(&key);
            }
        }
    }
    to_save
}

/// Takes the marks of the written proto chunks a save can check out now. One that a job holds
/// (`None`) keeps its mark for the next save: a light view gives its chunk back without marking
/// it, so a mark taken here would be lost, and the chunk dropped unsaved with what its neighbours'
/// decoration put into it.
pub(super) fn take_free(
    written: &mut FxHashSet<(i32, i32)>,
    protos: &FxHashMap<(i32, i32), Option<Proto>>,
) -> Vec<(i32, i32)> {
    let (held, free): (Vec<_>, Vec<_>) =
        (written.drain()).partition(|key| matches!(protos.get(key), Some(None)));
    written.extend(held);
    free
}

/// Take save ownership before dispatch, so no generation job can mutate the view.
pub(super) fn checkout_protos(
    protos: &mut FxHashMap<(i32, i32), Option<Proto>>,
    light_views: &mut FxHashMap<(i32, i32), Arc<Chunk>>,
    keys: impl IntoIterator<Item = (i32, i32)>,
) -> Vec<ProtoSave> {
    keys.into_iter()
        .filter_map(|pos| {
            let proto = protos.get_mut(&pos)?.take()?;
            light_views.remove(&pos);
            Some(ProtoSave { pos, proto })
        })
        .collect()
}
