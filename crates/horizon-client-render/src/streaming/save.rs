//! World-exit abort, crash-stop handling, memory trimming, and proto saving.
use super::*;
use crate::{fast_hash::FxHashSet, world::World};
use std::sync::Arc;

/// How long a save's wait for the workers blocks before it looks again for a
/// crash stop (`Streaming::prepare_save`, `Drop`).
pub(super) const CRASH_POLL: std::time::Duration = std::time::Duration::from_millis(50);

impl Streaming {
    /// Register the panic hook's emergency-stop signal so the load and save
    /// waits can exit promptly when a worker panics, before the server
    /// teardown reaches `abort_generation`.
    pub fn register_emergency(&self, stop: Arc<std::sync::atomic::AtomicBool>) {
        let _ = self.shared.emergency.set(stop);
    }
    /// Abort unvisited background chunk generation, decoration, and meshing on world exit.
    /// The proto chunks of a queued decoration, finishing or light view come back as they are.
    /// `decorating`, `finishing` and `viewing` keep what a worker has started, and the jobs that
    /// still run (`Job::runs_after_abort`): a save takes their results (`save_waits`).
    pub fn abort_generation(&mut self) {
        let mut dropped = Vec::new();
        {
            let mut queue = (self.shared.queue.lock()).unwrap_or_else(|e| e.into_inner());
            // Under the lock: a job a worker took before this is run (`Jobs::run`).
            self.shared
                .aborted
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let mut saves = Vec::new();
            for item in std::mem::take(&mut queue.pending) {
                if item.job.runs_after_abort() {
                    saves.push(item);
                } else {
                    dropped.push(item.job);
                }
            }
            queue.pending = BinaryHeap::from(saves);
            queue.cancelled_meshes.clear();
        }
        for job in dropped {
            self.take_back(job);
        }
        self.generating.clear();
        self.failed.clear();
        self.generation_scan.invalidate();
        self.decorating_finals.clear();
        self.decorated_scan.dirty = true;
        self.ready.reset();
        self.waiting.clear();
        self.edge_since = None;
        self.meshing.clear();
        // `lighting` stays: a save must know whose light is out of date (`owed_light`).
        self.jobs.notify_all();
    }
    /// Undoes the checkout of a job no worker will run. One whose column was adopted since
    /// (`adopt_columns`) has nothing to come back to.
    fn take_back(&mut self, job: Job) {
        match job {
            Job::Decorate(x, z, region, finals) => {
                self.decorating -= 1;
                for (i, proto) in (*region).into_iter().enumerate() {
                    // A final chunk's slot holds no proto chunk.
                    if finals.iter().all(|(f, _)| *f != i) {
                        let key = self.stored(x + (i % 3) as i32 - 1, z + (i / 3) as i32 - 1);
                        self.return_proto(key, proto);
                    }
                }
            }
            // Only one no other streamer can have saved since: a shared one still runs.
            Job::Finish(proto, key, ..) => {
                if self.finishing.remove(&key) {
                    self.protos.insert(key, Some(proto));
                    // `update` took the mark, and nothing else would save it.
                    self.written.insert(key);
                }
            }
            Job::LightView(x, z, proto) => {
                self.viewing.remove(&(x, z));
                self.return_proto((x, z), proto);
            }
            _ => {}
        }
    }
    /// Puts a proto chunk back where its checkout left room for it.
    fn return_proto(&mut self, key: (i32, i32), proto: Proto) {
        if let Some(slot @ None) = self.protos.get_mut(&key) {
            *slot = Some(proto);
        }
    }
    /// `abort_generation` for a process that ends before its world opened: a
    /// generation job that is running may never return, so dropping this does
    /// not wait for one either. Saves in flight are still waited for.
    pub fn abandon_generation(&mut self) {
        self.abort_generation();
        self.decorating = 0;
        self.finishing.clear();
        self.viewing.clear();
        self.jobs.leave_running();
    }
    /// `abort_generation` for a crash stop: a worker that panicked cannot
    /// answer the job it was running, and the save must not wait for it (the
    /// `saving` jobs), or the crash hook's 30 s run out before the world is
    /// written.
    pub fn abort_generation_for_a_crash(&mut self) {
        self.shared
            .crashed
            .store(true, std::sync::atomic::Ordering::Release);
        self.abort_generation();
    }
    /// Gives back the capacity the column maps and per-update scratch grew to
    /// at a larger view, once it has settled after a render distance went
    /// down (`Game::update_world`, #19332). The entries left are the smaller
    /// view's; the maps keep their room otherwise, counted by the heap census
    /// under `streaming_plan`. Call only with no work in flight.
    pub fn shrink_to_fit(&mut self) {
        self.dropped_new.shrink_to_fit();
        self.generating.shrink_to_fit();
        self.protos.shrink_to_fit();
        self.light_views.shrink_to_fit();
        self.decorated.shrink_to_fit();
        self.decorating_finals.shrink_to_fit();
        self.viewing.shrink_to_fit();
        self.finishing.shrink_to_fit();
        self.lighting.shrink_to_fit();
        self.meshing.shrink_to_fit();
        self.compile_started.shrink_to_fit();
        self.lit.shrink_to_fit();
        self.meshed.shrink_to_fit();
        self.waiting.shrink_to_fit();
        self.written.shrink_to_fit();
        self.light_snapshots.shrink_to_fit();
        self.light_backlog.shrink_to_fit();
        self.light_raced.shrink_to_fit();
        self.deferred.shrink_to_fit();
        self.received_scratch.shrink_to_fit();
        self.finalize_scratch.shrink_to_fit();
        self.light_scratch.shrink_to_fit();
        self.gone_scratch.shrink_to_fit();
        self.mesh_candidates_scratch.shrink_to_fit();
        self.mesh_jobs_scratch.shrink_to_fit();
        self.light_log.shrink_to_fit();
        self.foreign.shrink_to_fit();
        self.failed.shrink_to_fit();
        self.generation_scan.shrink_to_fit();
        self.decoration_order.shrink_to_fit();
    }
    /// Save what generation holds outside the world: the proto chunks
    /// decoration wrote to. With `wait`, the decorations, columns and saves
    /// in flight are waited for first (their proto chunks are out in the
    /// jobs) and the protos are saved here, before the world's chunks;
    /// otherwise a worker saves them (vanilla's autosave hands its chunks to
    /// the IOWorker too), and those out in jobs are saved later, as they
    /// unload or at the next save.
    pub fn save(&mut self, world: &mut World, wait: bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            match self.prepare_save(world, wait, deadline) {
                SaveStep::Full(chunk) => self.save_finished(chunk),
                SaveStep::Protos(protos) => {
                    self.finish_save(protos, wait);
                    return;
                }
                SaveStep::Pending => unreachable!(),
            }
        }
    }

    /// Whether a crash stop (a dead worker, or the panic hook's emergency
    /// signal) gave up on the work still out.
    pub(super) fn crash_stopping(&self) -> bool {
        use std::sync::atomic::Ordering;
        self.shared.crashed.load(Ordering::Relaxed)
            || self
                .shared
                .emergency
                .get()
                .is_some_and(|e| e.load(Ordering::Relaxed))
    }

    /// Whether a save has to wait for more: the jobs out, and the decoration, finishing and
    /// light-view work in flight, unless a crash stop gave up on them. After an abort only
    /// started jobs are counted there, and those that still run.
    pub(super) fn save_waits(&self) -> bool {
        use std::sync::atomic::Ordering;
        let crashed = self.shared.crashed.load(Ordering::Acquire);
        let emergency = self
            .shared
            .emergency
            .get()
            .is_some_and(|e| e.load(Ordering::Relaxed));
        (!crashed && !emergency && self.saving > 0)
            // A worker that panicked never sends its result, and the process waits for this save.
            || ((self.decorating > 0 || !self.finishing.is_empty() || !self.viewing.is_empty())
                && !self.crash_stopping()
                && !crate::crash::worker_crashed())
    }

    /// The lit columns whose light is behind their blocks: a relight of theirs is queued or
    /// running, or an edit near them has not been lit yet (light reaches up to 15 blocks, so
    /// into the eight columns around it). A save writes them as not lit rather than wait.
    pub fn owed_light(&self, world: &World) -> FxHashSet<(i32, i32)> {
        let mut owed: FxHashSet<(i32, i32)> = world
            .dirty_light
            .iter()
            .chain(self.lighting.keys())
            .copied()
            .collect();
        let alias = world.chunks.alias();
        for &((x, _, z), old, new) in &world.light_edits {
            if self.light_tables.differs(old, new) {
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        owed.insert(alias.chunk((x >> 4) + dx, (z >> 4) + dz));
                    }
                }
            }
        }
        owed.retain(|key| world.chunks.get(key).is_some_and(|c| c.lit));
        owed
    }

    /// The result `wait` already took out of the mailbox, if a save waits for it (`save_waits`):
    /// the first deferred one, as `wait` takes none while there are any.
    pub(super) fn deferred_for_save(&mut self) -> Option<Done> {
        let waited_for = matches!(
            self.deferred.first()?,
            Done::Decorated(..) | Done::Generated(..) | Done::Saved(..) | Done::LightView(..)
        );
        waited_for.then(|| self.deferred.remove(0))
    }

    /// Check out the proto saves, yielding for late full saves first.
    pub fn prepare_save(
        &mut self,
        world: &mut World,
        wait: bool,
        deadline: std::time::Instant,
    ) -> SaveStep {
        if !wait {
            let written = take_free(&mut self.written, &self.protos);
            return SaveStep::Protos(self.checkout_protos(written));
        }
        while self.save_waits() {
            // Only an emergency (crash or panic) bypasses the drain; a normal
            // shutdown's abort still waits for outstanding saves.
            if self.crash_stopping() {
                break;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                log::warn!("Horizon: chunk generation did not finish before saving");
                break;
            }
            // A short receive, so a crash or panic that lands while this
            // waits is seen at the top of the loop instead of after the
            // whole deadline.
            let left = deadline.saturating_duration_since(now);
            let done = (self.deferred_for_save())
                .or_else(|| self.shared.done.recv_timeout(left.min(CRASH_POLL)));
            match done {
                Some(Done::Decorated(x, z, region, finals, writes)) => {
                    self.receive_decorated(x, z, *region, finals, writes, world)
                }
                Some(Done::Generated(chunk, read)) => {
                    if let Some(chunk) = self.receive_generated(chunk, read, world) {
                        return SaveStep::Full(chunk);
                    }
                }
                Some(Done::Saved(protos)) => self.receive_saved(protos, world),
                Some(Done::LightView(x, z, proto, view)) => {
                    self.receive_light_view(x, z, proto, view, world)
                }
                Some(other) => self.deferred.push(other),
                None => {}
            }
        }
        let written = take_free(&mut self.written, &self.protos);
        SaveStep::Protos(self.checkout_protos(written))
    }

    /// Complete a prepared save, returning synchronous protos to streaming.
    pub fn finish_save(&mut self, protos: Vec<ProtoSave>, wait: bool) {
        if wait {
            if !protos.is_empty() {
                let refs: Vec<&Proto> = protos.iter().map(|p| &p.proto).collect();
                self.saves.save_protos(&refs);
                self.ready.reset();
                for proto in protos {
                    self.protos.insert(proto.pos, Some(proto.proto));
                }
            }
        } else {
            self.submit_protos(protos);
        }
    }
    /// Finish generation for a closing world without waiting on the event
    /// loop. No new generation is scheduled while the save screen is shown.
    /// Poll generation and yield for each late full save before proto submission.
    /// The caller keeps the same deadline across every yield in this tick.
    pub fn prepare_poll_save(
        &mut self,
        world: &mut World,
        deadline: std::time::Instant,
    ) -> SaveStep {
        self.prepare_poll_save_with_clock(world, deadline, std::time::Instant::now)
    }

    pub(super) fn prepare_poll_save_with_clock(
        &mut self,
        world: &mut World,
        deadline: std::time::Instant,
        mut now: impl FnMut() -> std::time::Instant,
    ) -> SaveStep {
        while now() < deadline {
            let Some(done) = (self.deferred_for_save()).or_else(|| self.shared.done.try_recv())
            else {
                break;
            };
            match done {
                Done::Decorated(x, z, region, finals, writes) => {
                    self.receive_decorated(x, z, *region, finals, writes, world)
                }
                Done::Generated(chunk, read) => {
                    if let Some(chunk) = self.receive_generated(chunk, read, world) {
                        return SaveStep::Full(chunk);
                    }
                }
                Done::Saved(protos) => self.receive_saved(protos, world),
                Done::LightView(x, z, proto, view) => {
                    self.receive_light_view(x, z, proto, view, world)
                }
                other => self.deferred.push(other),
            }
        }
        if now() >= deadline {
            return SaveStep::Pending;
        }
        if self.save_waits() {
            return SaveStep::Pending;
        }
        let written = take_free(&mut self.written, &self.protos);
        SaveStep::Protos(self.checkout_protos(written))
    }
}
