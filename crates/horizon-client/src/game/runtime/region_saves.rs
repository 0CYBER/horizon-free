//! Each region saves itself (docs/hosting.md, "Regions"). A save of the server's (the autosave, `save-all`, a
//! mod's request) writes what the server's own game holds: the chunks and entities no region owns, the level's
//! data (level.dat, the border, the forced chunks, maps, scores and the rest of the global tick's data) and the
//! players it holds. It brings no region home: it asks each resident region for a save, which the region runs on
//! its own thread at the end of its next tick: its chunks, its entities and its players. The regions share the
//! level's save folder, so their writes to one `.mca` file go through that file's lock and the folder's one
//! writer, and no region waits for another.
//!
//! The ask reaches a region at the start of its next tick, wherever it is in its own schedule.
//! A region's save that fails (an entity pass of its own outstanding) is tried again at the end of its next tick.
//! An entity handed to another region while a round runs ([`Parcel`](super::region_entities::Parcel)) is in
//! exactly one save of it. Its parcel carries the last round its sender wrote it in. A region that has not written
//! that round yet holds the parcel until it has (its own write of the round would add a second copy); a game that
//! has written a later round than the parcel's writes its entities again once it has taken the parcel in (the
//! sender's write of that round leaves it out, and so did its own).
//!
//! A dedicated server's stop brings no region home either: each region's players leave, are saved and sent away,
//! and its part is written, on its own game while it rests (`stop_region`). Closing the world still brings every
//! region home first.
use super::*;

/// Returned when a region game's write is aborted because the watchdog abandoned it or its
/// generation changed before committing to disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RegionAbandoned;

impl std::fmt::Display for RegionAbandoned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("region save aborted: region was abandoned")
    }
}

impl std::error::Error for RegionAbandoned {}

pub(super) fn is_region_abandoned_err(err: &(dyn std::error::Error + 'static)) -> bool {
    err.is::<RegionAbandoned>() || err.is::<horizon_client::save::WriteFenced>()
}

/// Outcome of attempting a region's due save (`Game::try_save_region_if_due`).
pub(super) enum RegionSaveStep {
    /// Nothing was due, or the due save completed successfully.
    Ok,
    /// The region was abandoned / fenced and will not write further.
    Abandoned,
    /// The save failed with an error; `SaveRounds::due` remains set for a future tick retry.
    Failed(String),
}

/// Maximum window over which routine region autosaves are spread when the provenance writer's
/// last checkpoint write cost is known.
const MAX_ROUTINE_SAVE_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

/// Bounded stagger window derived from the provenance writer's last checkpoint write duration.
fn routine_save_window(checkpoint_write: Option<std::time::Duration>) -> std::time::Duration {
    checkpoint_write.map_or(std::time::Duration::ZERO, |took| {
        took.min(MAX_ROUTINE_SAVE_WINDOW)
    })
}

/// Start delay for the `rank`-th region out of `count` in a routine save round spread over `window`.
fn routine_save_delay(
    rank: usize,
    count: usize,
    window: std::time::Duration,
) -> std::time::Duration {
    if count <= 1 || window.is_zero() {
        return std::time::Duration::ZERO;
    }
    let nanos = (window.as_nanos() * (rank.min(count - 1) as u128)) / (count as u128);
    std::time::Duration::from_nanos(nanos as u64)
}

fn merge_due_at(
    left_due: Option<(u64, bool)>,
    left_at: Option<std::time::Instant>,
    right_due: Option<(u64, bool)>,
    right_at: Option<std::time::Instant>,
) -> Option<std::time::Instant> {
    match (left_due, right_due) {
        (Some((_, true)), _) | (_, Some((_, true))) => None,
        (Some(_), Some(_)) => left_at.zip(right_at).map(|(a, b)| a.min(b)),
        (Some(_), None) => left_at,
        (None, Some(_)) => right_at,
        (None, None) => None,
    }
}

/// The saves the server asked of its regions, and where a region stands with them.
#[derive(Default)]
pub(super) struct SaveRounds {
    /// The server's game: the last save it asked of the regions, and the last that asked for the chunks to be on
    /// disk when it ends (`save-all flush`, a save that waits).
    asked: u64,
    flush: u64,
    /// The server's game: the last save round whose write succeeded (stamped on outgoing parcels so
    /// a failed save never claims a round it did not write).
    completed: u64,
    /// A region's game: the save it was asked for and has not run yet (with whether it waits for the disk), and
    /// the last one it ran.
    pub(super) due: Option<(u64, bool)>,
    /// Earliest time a routine (non-flushing) `due` save should run, so resident regions do not all
    /// hit the writer together while a provenance checkpoint is publishing. `None` runs immediately.
    due_at: Option<std::time::Instant>,
    pub(super) saved: u64,
    /// A region's game: whether the last round it ran waited for the disk.
    saved_flush: bool,
    /// Entities taken in from a parcel the last round this game wrote left out: written again
    /// ([`Game::write_crossed_entities`]).
    pub(super) resave: bool,
    /// The latest save round whose attempt failed (cleared once a save succeeds), surfaced to
    /// `wait_for_region_saves` so a failed save breaks out cleanly instead of spinning.
    pub(super) last_save_error: Option<(u64, String)>,
}

impl SaveRounds {
    /// Records an incoming save ask with an optional earliest start time for routine rounds.
    /// Explicit (`not_before == None`), flushing, and already-immediate pending saves stay immediate.
    /// A pending routine save keeps the earlier deadline when the same round or a newer one arrives,
    /// matching [`Self::absorb`], so repeated asks cannot push the write past the original bound.
    fn apply_ask(&mut self, (asked, flush): (u64, u64), not_before: Option<std::time::Instant>) {
        if asked <= self.saved {
            return;
        }
        let flush = flush > self.saved || self.due.is_some_and(|(_, f)| f);
        let due_at = if flush || not_before.is_none() {
            None
        } else if self.due.is_some() {
            // Same round or a newer one: earlier deadline wins; an immediate pending save stays
            // immediate (`due_at == None`).
            self.due_at
                .zip(not_before)
                .map(|(existing, incoming)| existing.min(incoming))
        } else {
            not_before
        };
        self.due = Some((asked, flush));
        self.due_at = due_at;
    }

    /// Whether a due non-flushing save should wait until its stagger deadline at `now`.
    fn is_deferred(&self, now: std::time::Instant) -> bool {
        matches!(self.due, Some((_, false))) && self.due_at.is_some_and(|due_at| now < due_at)
    }

    /// Whether `save` still needs to be applied to this region without clobbering an inherited
    /// staggered deadline for the same routine round.
    pub(super) fn needs_ask(&self, (asked, flush): (u64, u64)) -> bool {
        if asked <= self.saved {
            return false;
        }
        let current_round = self.due.map_or(0, |(r, _)| r);
        let current_flush = self.due.is_some_and(|(_, f)| f);
        asked > current_round || (flush > self.saved && !current_flush)
    }

    /// Merges another region game's save state into this game's when absorbing or landing it.
    pub(super) fn absorb(&mut self, other: &mut SaveRounds, into_worker: bool) {
        if into_worker {
            let self_saved = self.saved;
            let self_saved_flush = self.saved_flush;
            let other_saved = other.saved;
            let other_saved_flush = other.saved_flush;
            let min_saved = self_saved.min(other_saved);
            let max_saved = self_saved.max(other_saved);
            self.saved = min_saved;
            self.saved_flush = self_saved_flush && other_saved_flush;
            let merged_due_at = merge_due_at(self.due, self.due_at, other.due, other.due_at);
            self.due = match (self.due, other.due) {
                (Some((r1, f1)), Some((r2, f2))) => Some((r1.max(r2), f1 || f2)),
                (Some(d), None) | (None, Some(d)) => Some(d),
                (None, None) => None,
            };
            self.due_at = merged_due_at;
            if max_saved > min_saved {
                let due_round = self.due.map_or(max_saved, |(r, _)| r.max(max_saved));
                let due_flush =
                    self.due.is_some_and(|(_, f)| f) || self_saved_flush || other_saved_flush;
                self.due = Some((due_round, due_flush));
                if due_flush {
                    self.due_at = None;
                }
            }
            self.resave |= other.resave;
            self.last_save_error = None;
        } else {
            // Landing back into the server game: keep any pending resave and preserve any
            // unfinished/failed region save obligation (chunks, entities, players, flush) in
            // `self.due` without clobbering the server's `asked`/`completed` counters.
            self.resave |= other.resave;
            if let Some((round, flush)) = other.due {
                self.due = Some(match self.due {
                    Some((r, f)) => (r.max(round), f || flush),
                    None => (round, flush),
                });
                self.due_at = None;
            }
        }
        *other = SaveRounds::default();
    }

    /// Initializes a freshly lent or split-off region's save state from its parent game.
    pub(super) fn inherit_from(&mut self, parent: &SaveRounds, parent_is_worker: bool) {
        *self = SaveRounds::default();
        if parent_is_worker {
            self.saved = parent.saved;
            self.saved_flush = parent.saved_flush;
            self.due = parent.due;
            self.due_at = parent.due_at;
        } else {
            self.saved = parent.completed;
            self.saved_flush = parent.completed > 0 && parent.flush == parent.completed;
        }
    }
}

/// Regions whose part of a save is not on the disk: the save is not complete.
#[derive(Debug)]
pub(super) struct RegionsNotSaved(String);

impl std::fmt::Display for RegionsNotSaved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "not saved: {}", self.0)
    }
}

impl std::error::Error for RegionsNotSaved {}

impl Game<'_> {
    /// Whether this game is still authorized to commit writes to disk.
    ///
    /// Returns `false` once the watchdog has abandoned this region (`RegionCell::abandoned`,
    /// written with `Ordering::Release` in `Game::let_region_go` before releasing the region's
    /// sections, and read with `Ordering::Acquire` here and under `SaveDir::pending` inside
    /// `SaveDir::register_fenced`). Each `RegionCell` owns a distinct `Arc<AtomicBool>` bound to
    /// one region lifetime (cleared when recycled into `Spares`), so an abandoned region cannot
    /// commit stale writes after let-go.
    pub(super) fn region_write_allowed(&self) -> bool {
        !self.region_abandoned()
    }

    /// Records that the server completed a save round and asks every resident region for its part,
    /// with its chunks on disk when it ends if `durable`. Returns the new round number.
    pub(super) fn ask_regions_to_save(&mut self, durable: bool) -> u64 {
        let saves = &mut self.regions.saves;
        saves.asked += 1;
        saves.completed = saves.asked;
        if durable {
            saves.flush = saves.asked;
        }
        saves.asked
    }

    /// The last save the server asked of its regions, and the last that waits for the disk.
    pub(super) fn save_ask(&self) -> (u64, u64) {
        (self.regions.saves.asked, self.regions.saves.flush)
    }

    /// A region's game: the server's [`Game::save_ask`] taken in immediately (explicit saves and
    /// durable flushes clear any pending stagger deadline).
    pub(super) fn take_save_ask(&mut self, save: (u64, u64)) {
        self.take_save_ask_at(save, None);
    }

    /// A region's game: the server's [`Game::save_ask`] taken in, run at the end of its first tick
    /// at or after `not_before` unless a flush or immediate ask clears the deadline.
    pub(super) fn take_save_ask_at(
        &mut self,
        save: (u64, u64),
        not_before: Option<std::time::Instant>,
    ) {
        self.regions.saves.apply_ask(save, not_before);
    }

    /// Posts the current save ask to every non-stopped resident region across all levels. When
    /// `wait` is true (`save-all flush`), waits boundedly until every active region finishes that
    /// save round (or fails / is abandoned / times out). Routine non-durable asks with `stagger`
    /// spread across a bounded window sized from the last provenance checkpoint write cost.
    pub(super) fn dispatch_region_save_ask(&mut self, wait: bool, stagger: bool) {
        let save = self.save_ask();
        if save.0 == 0 {
            return;
        }
        let durable_round = save.1 >= save.0;
        let window = if stagger && !durable_round {
            let last_checkpoint = self
                .lan
                .as_ref()
                .and_then(|host| host.hub.provenance())
                .and_then(|sink| sink.last_checkpoint_write());
            routine_save_window(last_checkpoint)
        } else {
            std::time::Duration::ZERO
        };
        let mut targets: Vec<(Dim, super::region_map::RegionId, usize)> = Vec::new();
        for (&dim, set) in &self.regions.resident {
            for (idx, slot) in set.games.iter().enumerate() {
                if !slot.stopped && save.0 > slot.save_sent {
                    targets.push((dim, slot.uid, idx));
                }
            }
        }
        targets.sort_by_key(|(dim, uid, _)| (dim.id(), *uid));
        let count = targets.len();
        let now = std::time::Instant::now();
        for (rank, (dim, _, idx)) in targets.into_iter().enumerate() {
            let delay = routine_save_delay(rank, count, window);
            let not_before = (!delay.is_zero()).then(|| now + delay);
            if let Some(slot) = self
                .regions
                .resident
                .get_mut(&dim)
                .and_then(|set| set.games.get_mut(idx))
            {
                slot.save_sent = save.0;
                slot.post(move |w| w.take_save_ask_at(save, not_before));
            }
        }
        if wait {
            // Every region that fails is named in the log there.
            let _ = self.wait_for_region_saves(save.0, Some(self.tick_was_due()));
        }
    }

    /// When the tick this save runs in was due: several saves in one tick share the server watchdog's time.
    pub(super) fn tick_was_due(&self) -> std::time::Instant {
        let now = std::time::Instant::now();
        let due = self
            .server_tick_deadline
            .filter(|_| self.is_dedicated_server());
        due.map_or(now, |due| due.min(now))
    }

    /// Whether every region has written its part of save round `round`. One that stopped has written its last. One that
    /// was split off and has no slot yet has not: its parent's part is without it.
    pub(super) fn regions_have_saved(&self, round: u64) -> bool {
        let mut slots = (self.regions.resident.values()).flat_map(|set| &set.games);
        // The round first: the region reports what it split off before the save that is without it.
        slots.all(|slot| (slot.stopped || slot.saved_round() >= round) && !slot.has_born())
    }

    /// Boundedly waits for every non-stopped resident region across all levels to complete save
    /// round `target_round` (bounded by the region watchdog limit). Logs a warning naming any
    /// region that failed, went away, or did not finish in time, without spinning on failed slots, and returns those
    /// as the error. `tick_due` is set when the server goes on after this save: the wait then ends before the server's
    /// own watchdog, which counts from when the tick was due and has the same limit by default, would stop it.
    pub(super) fn wait_for_region_saves(
        &mut self,
        target_round: u64,
        tick_due: Option<std::time::Instant>,
    ) -> std::result::Result<(), RegionsNotSaved> {
        let now = std::time::Instant::now();
        let limit = super::region_cell::hang_limit();
        // The regions have a moment in any case, however long the rest of the save, or a save before it, took: as far
        // as there is time left. Past the limit no watchdog runs.
        let deadline = tick_due.map_or(now + limit, |due| {
            let moment = now + limit / 12;
            let over = due + limit;
            let moment = if now < over {
                moment.min(over - limit / 12)
            } else {
                moment
            };
            (due + limit * 3 / 4).max(moment)
        });
        let save = self.save_ask();
        let mut skipped: horizon_client::fast_hash::FxHashSet<super::region_map::RegionId> =
            horizon_client::fast_hash::FxHashSet::default();
        loop {
            let mut pending: Vec<(Dim, super::region_map::RegionId, u64)> = Vec::new();
            let mut wait_cell: Option<std::sync::Arc<super::region_cell::RegionCell>> = None;
            for (&dim, set) in &mut self.regions.resident {
                for slot in &mut set.games {
                    if slot.stopped
                        || slot.saved_round() >= target_round
                        || skipped.contains(&slot.uid)
                    {
                        continue;
                    }
                    // A region held by the server thread (e.g. parked for a pending merge via
                    // `slot.keep`) will not tick until the next server turn: run its due save now
                    // while we hold exclusive access to its game, guarded against panics.
                    if let Some(w) = slot.game.as_deref_mut() {
                        let scope = w.regions.pass_owner.scope();
                        let outcome =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                w.take_save_ask(save);
                                w.try_save_region_if_due()
                            }));
                        drop(scope);
                        match outcome {
                            Ok(RegionSaveStep::Ok) => {
                                slot.save_saved = slot.save_saved.max(w.regions.saves.saved);
                                if slot.saved_round() >= target_round {
                                    continue;
                                }
                                if skipped.insert(slot.uid) {
                                    log::warn!(
                                        "regions: save-all flush could not advance parked region {} of {} \
                                         to round {target_round} (saved={})",
                                        slot.uid,
                                        dim.id(),
                                        slot.saved_round()
                                    );
                                }
                                continue;
                            }
                            Ok(RegionSaveStep::Abandoned) => {
                                if skipped.insert(slot.uid) {
                                    log::warn!(
                                        "regions: save-all flush skipped abandoned region {} of {} for round {target_round}",
                                        slot.uid,
                                        dim.id()
                                    );
                                }
                                continue;
                            }
                            Ok(RegionSaveStep::Failed(err)) => {
                                if skipped.insert(slot.uid) {
                                    log::warn!(
                                        "regions: save-all flush failed for parked region {} of {} on round {target_round}: {err}",
                                        slot.uid,
                                        dim.id()
                                    );
                                }
                                continue;
                            }
                            Err(_) => {
                                slot.cell.mark_failed(
                                    "a parked region panicked during save-all flush".to_owned(),
                                );
                                if skipped.insert(slot.uid) {
                                    log::warn!(
                                        "regions: save-all flush caught panic in parked region {} of {} on round {target_round}",
                                        slot.uid,
                                        dim.id()
                                    );
                                }
                                continue;
                            }
                        }
                    } else {
                        match slot.cell.try_parked_save(save, target_round) {
                            super::region_cell::SaveWait::Done(saved) => {
                                slot.save_saved = slot.save_saved.max(saved);
                                continue;
                            }
                            super::region_cell::SaveWait::Gone => {
                                if skipped.insert(slot.uid) {
                                    log::warn!(
                                        "regions: save-all flush skipped region {} of {} for round {target_round} \
                                         because it failed, retired, or was abandoned",
                                        slot.uid,
                                        dim.id()
                                    );
                                }
                                continue;
                            }
                            super::region_cell::SaveWait::Failed(err) => {
                                if skipped.insert(slot.uid) {
                                    log::warn!(
                                        "regions: save-all flush failed for region {} of {} on round {target_round}: {err}",
                                        slot.uid,
                                        dim.id()
                                    );
                                }
                                continue;
                            }
                            super::region_cell::SaveWait::Pending(saved) => {
                                slot.save_saved = slot.save_saved.max(saved);
                                if wait_cell.is_none() {
                                    wait_cell = Some(std::sync::Arc::clone(&slot.cell));
                                }
                            }
                        }
                    }
                    pending.push((dim, slot.uid, slot.saved_round()));
                }
            }
            // What a region split off as this save began is not in that region's part, and has its own to write:
            // also if that one, or another, never gets to its part.
            let mut born = false;
            for set in self.regions.resident.values_mut() {
                let before = set.games.len();
                set.games.iter_mut().for_each(|slot| slot.look());
                set.take_in_born();
                born |= set.games.len() > before;
            }
            if born {
                continue;
            }
            if pending.is_empty() {
                if skipped.is_empty() {
                    return Ok(());
                }
                let mut names: Vec<_> = skipped.iter().map(|uid| format!("region {uid}")).collect();
                names.sort_unstable();
                return Err(RegionsNotSaved(names.join(", ")));
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                let names: Vec<String> = pending
                    .iter()
                    .map(|(dim, uid, saved)| {
                        format!(
                            "region {uid} of {} (saved={saved}, wanted={target_round})",
                            dim.id()
                        )
                    })
                    .collect();
                log::warn!(
                    "regions: save-all flush timed out waiting for {} region(s) to finish round {target_round}: {}",
                    names.len(),
                    names.join(", ")
                );
                let failed = skipped.iter().map(|uid| format!("region {uid}"));
                let names: Vec<String> = names.into_iter().chain(failed).collect();
                return Err(RegionsNotSaved(names.join(", ")));
            }
            let step = (deadline - now).min(std::time::Duration::from_millis(25));
            if let Some(cell) = wait_cell {
                cell.wait_for_save(target_round, step);
            } else {
                std::thread::sleep(step);
            }
        }
    }

    /// A region's game, at the end of its tick on its own thread: the save it was asked for, if any. A region the
    /// watchdog let go writes nothing: its chunks are read again from disk.
    pub(super) fn save_region_if_due(&mut self) {
        if let RegionSaveStep::Failed(e) = self.try_save_region_if_due() {
            log::warn!(
                "a region of {} did not save, tried again after its next tick: {e}",
                self.dim.id()
            );
        }
    }

    /// Retries any unfinished landed region save (`due`) or crossed-entity resave (`resave`) on the
    /// server game, including during frozen ticks when `tick_world_regions` is skipped.
    pub(super) fn retry_pending_landed_saves(&mut self) {
        if self.regions.worker {
            return;
        }
        self.save_region_if_due();
        self.write_crossed_entities();
    }

    /// Completes any deferred routine save before this region lands back into the server game.
    pub(super) fn flush_pending_save_for_landing(&mut self) {
        if self.regions.saves.due.is_some() {
            self.regions.saves.due_at = None;
            self.save_region_if_due();
        }
    }

    /// Attempts the region's due save (or a failed landed region save on the server game) and
    /// reports whether it succeeded, was abandoned, or failed.
    pub(super) fn try_save_region_if_due(&mut self) -> RegionSaveStep {
        if !self.region_write_allowed() {
            return RegionSaveStep::Abandoned;
        }
        let Some((round, flush)) = self.regions.saves.due else {
            return RegionSaveStep::Ok;
        };
        // A crossing parcel stays held until this region writes the sender's round, so the entity
        // is in neither live list. Waiting out a stagger deadline would leave it gone for that
        // window; a held parcel runs the due save at the next opportunity instead.
        if self.regions.saves.is_deferred(std::time::Instant::now())
            && self.regions.crossing.held_entities_in_dim(self.dim) == 0
        {
            return RegionSaveStep::Ok;
        }
        let saved = if self.regions.worker {
            self.save_region(flush)
        } else {
            // Retry a landed region's unfinished save without advancing `asked` or re-notifying
            // other resident regions.
            self.save_level_pass_inner(false, flush, true, false, false)
                .and_then(|()| {
                    if !self.region_write_allowed() {
                        return Err(RegionAbandoned.into());
                    }
                    self.save_region_level_data();
                    if !self.region_write_allowed() {
                        return Err(RegionAbandoned.into());
                    }
                    self.save_region_players(flush)
                })
        };
        match saved {
            Ok(()) => {
                if !self.region_write_allowed() {
                    return RegionSaveStep::Abandoned;
                }
                if self.regions.worker {
                    if round > self.regions.saves.saved {
                        self.regions.tasks.arrivals.written(self.queue_id());
                    }
                    self.regions.saves.saved = round;
                    self.regions.saves.saved_flush = flush;
                }
                self.regions.saves.due = None;
                self.regions.saves.due_at = None;
                self.regions.saves.resave = false;
                self.regions.saves.last_save_error = None;
                // The parcels held for this round are taken in now that it is written without them.
                self.release_held_parcels();
                RegionSaveStep::Ok
            }
            Err(e) if is_region_abandoned_err(&*e) || !self.region_write_allowed() => {
                RegionSaveStep::Abandoned
            }
            Err(e) => {
                let msg = e.to_string();
                self.regions.saves.last_save_error = Some((round, msg.clone()));
                RegionSaveStep::Failed(msg)
            }
        }
    }

    /// The last save round this game's write holds what it holds: a region's own last save; the server's game
    /// writes its part of a round before asking the regions for it.
    pub(super) fn save_round_written(&self) -> u64 {
        let saves = &self.regions.saves;
        if self.regions.worker {
            saves.saved
        } else {
            saves.completed
        }
    }

    /// The entities this game holds, written again because a parcel taken in brought entities the last round it
    /// wrote left out (region_saves.rs). A region with a save due writes them in it at the end of this tick.
    pub(super) fn write_crossed_entities(&mut self) {
        if !std::mem::take(&mut self.regions.saves.resave) || !self.region_write_allowed() {
            return;
        }
        let flush = if self.regions.worker {
            let saves = &self.regions.saves;
            if saves.due.is_some() {
                return;
            }
            saves.saved_flush
        } else {
            let flush = {
                let saves = &self.regions.saves;
                saves.completed > 0 && saves.flush == saves.completed
            };
            if let Some((round, due_flush)) = self.regions.saves.due {
                self.regions.saves.due = Some((round, due_flush || flush));
                return;
            }
            flush
        };
        let written = self.save_entities(false).and_then(|()| {
            if !self.region_write_allowed() {
                return Err(RegionAbandoned.into());
            }
            if flush {
                self.save.flush_queued()?;
                self.save.ensure_durable()
            } else {
                Ok(())
            }
        });
        if let Err(e) = written {
            if is_region_abandoned_err(&*e) || !self.region_write_allowed() {
                return;
            }
            log::warn!(
                "regions: the entities {} took in during a save were not written: {e}",
                self.dim.id()
            );
            let saves = &mut self.regions.saves;
            if self.regions.worker {
                saves.due = Some((saves.saved, flush));
            } else {
                saves.resave = true;
            }
        }
    }

    /// A region's game at the server's stop, while it rests: `PlayerList.removeAll` for the players it holds (the
    /// mods hear of their leave, each one's menu closes and they are saved), each is sent away as the server's
    /// own are, and its part of the level is written with its chunks on disk. A region the watchdog let go writes
    /// nothing.
    pub(super) fn stop_region(&mut self) -> Result<()> {
        if !self.region_write_allowed() {
            return Ok(());
        }
        // Seed the shutdown player-save ledger so `save_leaving_guests` retries failed writes once
        // and records any remaining `StopSave::Failed` entries for the server's stop summary.
        self.stop_ledger().begin_region();
        self.native_players_leaving();
        horizon_client::spans::startup::quiet_time("stop.regions.players", || {
            self.save_leaving_guests()
        });
        // A region has a recorder of its own: its open alert windows are made here, while the
        // server's writer still takes them.
        self.lan_recorder_stop();
        let autosave_err =
            horizon_client::spans::startup::quiet_time("stop.regions.autosaves", || {
                self.finish_player_autosaves(true).err()
            });
        if let Some(h) = self.lan.as_mut() {
            let conns: Vec<u32> = h.hub.guests.iter().map(|g| g.conn).collect();
            for conn in conns {
                h.hub.kick(
                    conn,
                    horizon_protocol::text::translatable(
                        "multiplayer.disconnect.server_shutdown",
                        &[],
                    ),
                );
            }
        }
        // `PlayerList.removeAll` frees every player's occupied bed before the
        // region's chunks are written, matching `finish_server_save`.
        self.free_level_player_beds();
        // Force-adopt every queued, held, and waiting parcel before the terminal write so no
        // crossed entity is left stranded outside the entity lists.
        self.adopt_parcels_for_terminal_write();
        let mut save_err = None;
        if let Err(e) = horizon_client::spans::startup::quiet_time("stop.regions.level", || {
            self.save_level_pass_inner(true, true, true, true, true)
        }) {
            if is_region_abandoned_err(&*e) || !self.region_write_allowed() {
                return Ok(());
            }
            log::error!(
                "a region of {} did not save at the stop: {e}",
                self.dim.id()
            );
            save_err = Some(e);
        }
        if (save_err.as_deref()).is_none_or(super::persist::is_partial_save) {
            self.regions.tasks.arrivals.written(self.queue_id());
        } else {
            self.regions.tasks.arrivals.keep_landed();
        }
        if self.region_write_allowed() {
            self.save_region_level_data();
        }
        let failed = self.failed_stop_saves();
        if failed > 0 {
            return Err(format!("region player files not saved: {failed}").into());
        }
        if let Some(e) = autosave_err {
            return Err(e);
        }
        if let Some(e) = save_err {
            return Err(e);
        }
        Ok(())
    }

    /// A region's own save: its chunks and entities (`save_level_pass`, which leaves the level's data to the
    /// server), the raids and the dragon fight it owns, and the players it holds.
    fn save_region(&mut self, flush: bool) -> Result<()> {
        if !self.region_write_allowed() {
            return Err(RegionAbandoned.into());
        }
        self.save_level_pass(false, flush, true)?;
        if !self.region_write_allowed() {
            return Err(RegionAbandoned.into());
        }
        self.save_region_level_data();
        if !self.region_write_allowed() {
            return Err(RegionAbandoned.into());
        }
        self.save_region_players(flush)?;
        Ok(())
    }

    /// `PlayerList.saveAll` for the players a region holds: each one's file, statistics and advancements, as the
    /// server's save does for its own (`save_game_metadata`). Waited for, so that a later write of a player
    /// handed to another region is never overtaken by this one.
    fn save_region_players(&mut self, flush: bool) -> Result<()> {
        if !self.is_dedicated_server() || !self.region_write_allowed() {
            return Ok(());
        }
        let abandoned = self.regions.abandoned.clone();
        let is_abandoned = || {
            abandoned
                .as_ref()
                .is_some_and(|a| a.load(std::sync::atomic::Ordering::Acquire))
        };
        let Some(host) = self.lan.as_mut() else {
            return Ok(());
        };
        host.hub.guests.update_all(|g| {
            if g.placed && g.participates_in_player_simulation() && !is_abandoned() {
                self.player_autosaves.enqueue(g, &self.world_root);
            }
        });
        if !self.region_write_allowed() {
            return Ok(());
        }
        if let Some(host) = self.lan.as_ref() {
            self.save_connected_guest_statistics(host, flush, None);
            for guest in host.hub.guests.iter() {
                if !self.region_write_allowed() {
                    return Ok(());
                }
                if host.play.contains_key(&guest.conn) {
                    self.save_guest_advancements(host, guest, flush);
                }
            }
        }
        if self.region_write_allowed() {
            self.finish_player_autosaves(true)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::SaveRounds;
    use horizon_client::save::{LevelShape, SaveDir, WriteFenced};
    use horizon_core::nbt::Tag;
    use std::sync::atomic::AtomicBool;

    /// The other regions save on: with the disk as slow as this there is always something queued.
    #[test]
    #[ignore = "daily"]
    fn a_region_waits_for_none_of_what_others_queue_meanwhile() {
        use horizon_client::{chunk::Chunk, save::together::faults};
        use std::sync::{Arc, atomic::Ordering};
        use std::time::{Duration, Instant};
        crate::game::region_teleport_tests::on_server_stack(|| {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path();
                game.build_registries();
                game.save = Arc::new(SaveDir::new(root.into(), LevelShape::OVERWORLD));
                game.regions.worker = true;
                let chunk = Arc::new(Chunk::empty(320, 0));
                game.world.chunks.insert((320, 0), chunk);
                game.world.modified.insert((320, 0));
                let slow = |_: &std::path::Path, kind: &str, _| {
                    if kind == "entities" {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    false
                };
                faults::set(root, Some(Arc::new(slow)));
                let over = Arc::new(AtomicBool::new(false));
                let pig = |n| {
                    Tag::compound([
                        ("id", Tag::String("minecraft:pig".into())),
                        ("UUID", Tag::IntArray(vec![1, 2, 3, n])),
                    ])
                };
                let began = Instant::now();
                let others: Vec<_> = (0..4)
                    .map(|i| {
                        let (save, over) = (game.save.clone(), over.clone());
                        std::thread::spawn(move || {
                            for n in 0..4000 {
                                if over.load(Ordering::Relaxed) {
                                    break;
                                }
                                let record = ((1000 + 32 * i, 0), vec![pig(n)]);
                                save.save_entities_later(vec![record]).unwrap();
                                std::thread::sleep(Duration::from_millis(5));
                            }
                        })
                    })
                    .collect();
                game.take_save_ask((1, 1));
                game.save_region_if_due();
                assert_eq!(game.regions.saves.saved, 1);
                // The others still write.
                let disk = SaveDir::new(root.into(), LevelShape::OVERWORLD);
                assert!(disk.raw_chunk(320, 0).is_some());
                // What a neighbour hands over after the flush is written again.
                game.regions.saves.resave = true;
                game.write_crossed_entities();
                let took = began.elapsed();
                assert_eq!(game.regions.saves.due, None);
                over.store(true, Ordering::Relaxed);
                others.into_iter().for_each(|other| other.join().unwrap());
                faults::set(root, None);
                assert!(took < Duration::from_secs(10), "{took:?}");
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_refused_player_does_not_hold_the_region_save_open() {
        use horizon_client::lan::playerdata;
        crate::game::region_teleport_tests::on_server_stack(|| {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                let dir = tempfile::tempdir().unwrap();
                game.world_root = dir.path().to_owned();
                game.options.execution_role =
                    crate::game::execution_role::ExecutionRole::DedicatedServer;
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(12, |g| g.placed = false)
                    .unwrap();
                let file = playerdata::path(dir.path(), 12);
                std::fs::create_dir_all(&file).unwrap();
                game.lan_guest_joined(12, &[], [3.0, 64.0, 5.0]);
                let refused = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                assert!(refused.disconnect_pending && !refused.placed);
                game.regions.worker = true;
                game.take_save_ask((1, 1));
                game.save_region_if_due();
                assert_eq!(game.regions.saves.saved, 1);
                assert!(game.regions.saves.due.is_none());
                assert!(
                    horizon_client::save::read_player_dat(&playerdata::path(dir.path(), 13))
                        .is_some()
                );
                assert!(file.is_dir());
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn region_autosave_repairs_player_records_and_flush_rewrites_both() {
        use crate::game::{execution_role::ExecutionRole, stats::player_json};
        use std::{
            fs,
            time::{Duration, SystemTime},
        };

        crate::game::region_teleport_tests::on_server_stack(|| {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                let dir = tempfile::tempdir().unwrap();
                game.world_root = dir.path().to_owned();
                game.options.execution_role = ExecutionRole::DedicatedServer;
                game.regions.worker = true;
                game.regions.abandoned = Some(std::sync::Arc::new(AtomicBool::new(false)));
                game.advancement_tree();
                let host = game.lan.as_mut().unwrap();
                host.play.entry(12).or_default().stats.custom("jump", 7);
                assert!(host.hub.guests.update(0, |g| g.advancements.grant(
                    "minecraft:story/root",
                    "crafting_table",
                    "2026-11-05 00:00:00 +0000"
                )));
                let stats = player_json(dir.path(), "stats", [0, 0, 0, 12]);
                let adv = player_json(dir.path(), "advancements", [0, 0, 0, 12]);
                let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(946684800);
                let mark = |path: &std::path::Path| {
                    fs::File::options()
                        .write(true)
                        .open(path)
                        .unwrap()
                        .set_modified(stamp)
                        .unwrap();
                };
                let bytes = || [fs::read(&stats).unwrap(), fs::read(&adv).unwrap()];

                game.save_region_players(false).unwrap();
                let first = bytes();
                let counters: serde_json::Value = serde_json::from_slice(&first[0]).unwrap();
                let progress: serde_json::Value = serde_json::from_slice(&first[1]).unwrap();
                assert_eq!(counters["stats"]["minecraft:custom"]["minecraft:jump"], 7);
                assert_eq!(progress["minecraft:story/root"]["done"], true);
                mark(&adv);
                game.save_region_players(false).unwrap();
                assert_eq!(fs::metadata(&adv).unwrap().modified().unwrap(), stamp);

                let hub = &mut game.lan.as_mut().unwrap().hub;
                let handed = hub.hand_guests(&[12]);
                hub.guests.extend(handed);
                game.save_region_players(false).unwrap();
                assert_ne!(fs::metadata(&adv).unwrap().modified().unwrap(), stamp);

                // Restored from another save with the same length.
                let older = String::from_utf8(first[1].clone())
                    .unwrap()
                    .replace("2026-", "2025-");
                assert_ne!(older.as_bytes(), first[1]);
                fs::write(&adv, older).unwrap();
                game.save_region_players(false).unwrap();
                assert_eq!(bytes(), first);
                fs::remove_file(&adv).unwrap();
                game.save_region_players(false).unwrap();
                assert_eq!(bytes(), first);

                mark(&adv);
                mark(&stats);
                game.save_region_players(true).unwrap();
                assert_eq!(bytes(), first);
                for path in [&adv, &stats] {
                    assert_ne!(fs::metadata(path).unwrap().modified().unwrap(), stamp);
                }
            });
        });
    }

    #[test]
    fn save_rounds_absorb_merges_saved_due_and_resave_and_resets_absorbed() {
        let mut a = SaveRounds {
            saved: 5,
            saved_flush: true,
            due: Some((6, false)),
            resave: false,
            ..SaveRounds::default()
        };
        let mut b = SaveRounds {
            saved: 3,
            saved_flush: false,
            due: Some((7, true)),
            resave: true,
            ..SaveRounds::default()
        };
        a.absorb(&mut b, true);
        assert_eq!(a.saved, 3, "merged saved is min");
        assert_eq!(
            a.due,
            Some((7, true)),
            "merged due is max round and OR flush"
        );
        assert!(a.resave, "merged resave is OR");
        assert_eq!(b.saved, 0);
        assert_eq!(b.due, None);
        assert!(!b.resave);

        // When one half already wrote round 4 (with flush) and the other only wrote round 2 with
        // no due set, merging schedules round 4 WITH flush preserved so the lagging half flushes
        // when re-saving round 4 and releases any round-4 held parcels.
        let mut c = SaveRounds {
            saved: 4,
            saved_flush: true,
            ..SaveRounds::default()
        };
        let mut d = SaveRounds {
            saved: 2,
            ..SaveRounds::default()
        };
        c.absorb(&mut d, true);
        assert_eq!(c.saved, 2);
        assert_eq!(c.due, Some((4, true)));

        // Symmetric direction: unflushed round 2 absorbing flushed round 4 also preserves flush.
        let mut e = SaveRounds {
            saved: 2,
            ..SaveRounds::default()
        };
        let mut f = SaveRounds {
            saved: 4,
            saved_flush: true,
            ..SaveRounds::default()
        };
        e.absorb(&mut f, true);
        assert_eq!(e.saved, 2);
        assert_eq!(e.due, Some((4, true)));

        // Neither half flushed: merged round 4 stays non-flushed.
        let mut g = SaveRounds {
            saved: 4,
            saved_flush: false,
            ..SaveRounds::default()
        };
        let mut h = SaveRounds {
            saved: 2,
            saved_flush: false,
            ..SaveRounds::default()
        };
        g.absorb(&mut h, true);
        assert_eq!(g.saved, 2);
        assert_eq!(g.due, Some((4, false)));

        // Inheriting on a split keeps the parent's completed save progress.
        let mut child = SaveRounds::default();
        child.inherit_from(&a, true);
        assert_eq!(child.saved, 3);
        assert_eq!(child.due, Some((7, true)));
    }

    #[test]
    fn save_entities_fenced_rejects_write_after_region_is_abandoned() {
        let dir = tempfile::tempdir().unwrap();
        let save = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
        let replacement = Tag::compound([
            ("id", Tag::String("minecraft:cow".into())),
            ("UUID", Tag::IntArray(vec![1, 2, 3, 4])),
        ]);
        save.save_entities(vec![((0, 0), vec![replacement.clone()])])
            .unwrap();

        let abandoned = AtomicBool::new(true);
        let stale = Tag::compound([
            ("id", Tag::String("minecraft:pig".into())),
            ("UUID", Tag::IntArray(vec![9, 9, 9, 9])),
        ]);
        let err = save
            .save_entities_fenced(vec![((0, 0), vec![stale])], true, Some(&abandoned))
            .expect_err("abandoned region write must be fenced");
        assert!(
            err.is::<WriteFenced>(),
            "expected WriteFenced error, got: {err}"
        );

        let reopened = SaveDir::new(dir.path().to_path_buf(), LevelShape::OVERWORLD);
        let on_disk = reopened.load_entities(0, 0);
        assert_eq!(
            on_disk,
            vec![replacement],
            "replacement region's newer entities must survive an abandoned write attempt"
        );
    }

    #[test]
    fn routine_save_stagger_uses_bounded_checkpoint_window() {
        use crate::game::region_saves::{routine_save_delay, routine_save_window};
        use std::time::Duration;
        assert_eq!(routine_save_window(None), Duration::ZERO);
        assert_eq!(routine_save_window(Some(Duration::ZERO)), Duration::ZERO);
        assert_eq!(
            routine_save_window(Some(Duration::from_millis(200))),
            Duration::from_millis(200)
        );
        assert_eq!(
            routine_save_window(Some(Duration::from_secs(30))),
            Duration::from_secs(2)
        );

        let window = Duration::from_millis(200);
        assert_eq!(routine_save_delay(0, 1, window), Duration::ZERO);
        assert_eq!(routine_save_delay(0, 4, Duration::ZERO), Duration::ZERO);
        let delays: Vec<Duration> = (0..4).map(|r| routine_save_delay(r, 4, window)).collect();
        assert_eq!(
            delays,
            vec![
                Duration::ZERO,
                Duration::from_millis(50),
                Duration::from_millis(100),
                Duration::from_millis(150),
            ]
        );
    }

    #[test]
    fn save_rounds_preserve_earlier_delay_and_clear_on_flush() {
        use crate::game::region_saves::merge_due_at;
        let now = std::time::Instant::now();
        let early = now + std::time::Duration::from_millis(50);
        let late = now + std::time::Duration::from_millis(200);

        let mut parent = SaveRounds {
            due: Some((3, false)),
            due_at: Some(late),
            saved: 2,
            ..SaveRounds::default()
        };
        assert!(!parent.needs_ask((3, 2)));
        assert!(parent.needs_ask((3, 3)));
        assert!(parent.needs_ask((4, 2)));

        let mut child = SaveRounds::default();
        child.inherit_from(&parent, true);
        assert_eq!(child.due, Some((3, false)));
        assert_eq!(child.due_at, Some(late));

        let mut other = SaveRounds {
            due: Some((3, false)),
            due_at: Some(early),
            saved: 2,
            ..SaveRounds::default()
        };
        parent.absorb(&mut other, true);
        assert_eq!(parent.due, Some((3, false)));
        assert_eq!(parent.due_at, Some(early));

        let mut flushing = SaveRounds {
            due: Some((3, true)),
            due_at: None,
            saved: 2,
            ..SaveRounds::default()
        };
        parent.absorb(&mut flushing, true);
        assert_eq!(parent.due, Some((3, true)));
        assert_eq!(parent.due_at, None);

        // `merge_due_at` forces `None` even when only one side carries a flush.
        assert_eq!(merge_due_at(Some((3, true)), Some(late), None, None), None);

        // Catch-up flush forced by `max_saved > min_saved` clears `due_at`.
        let mut behind = SaveRounds {
            saved: 1,
            saved_flush: true,
            due: Some((3, false)),
            due_at: Some(late),
            ..SaveRounds::default()
        };
        let mut ahead = SaveRounds {
            saved: 2,
            ..SaveRounds::default()
        };
        behind.absorb(&mut ahead, true);
        assert_eq!(behind.due, Some((3, true)));
        assert_eq!(behind.due_at, None);

        // `apply_ask` keeps earlier/immediate deadlines and clears on explicit or flush asks.
        let mut rounds = SaveRounds {
            saved: 1,
            ..SaveRounds::default()
        };
        rounds.apply_ask((2, 1), Some(late));
        assert_eq!(rounds.due, Some((2, false)));
        assert_eq!(rounds.due_at, Some(late));
        assert!(rounds.is_deferred(now));
        assert!(!rounds.is_deferred(late));

        rounds.apply_ask((2, 1), Some(early));
        assert_eq!(rounds.due_at, Some(early));

        // Explicit immediate ask clears `due_at`, and later staggered asks never re-defer it.
        rounds.apply_ask((2, 1), None);
        assert_eq!(rounds.due_at, None);
        assert!(!rounds.is_deferred(now));
        rounds.apply_ask((2, 1), Some(late));
        assert_eq!(rounds.due_at, None);
        rounds.apply_ask((3, 1), Some(late));
        assert_eq!(rounds.due_at, None);

        // Flush upgrades clear a pending routine stagger immediately.
        let mut deferred = SaveRounds {
            saved: 1,
            due: Some((2, false)),
            due_at: Some(late),
            ..SaveRounds::default()
        };
        deferred.apply_ask((2, 2), Some(late));
        assert_eq!(deferred.due, Some((2, true)));
        assert_eq!(deferred.due_at, None);
        assert!(!deferred.is_deferred(now));

        // Landing a region with a still-pending save (e.g. after a failed flush) preserves the full
        // `due` obligation (round + flush, immediate) without touching server `asked`/`completed`.
        let mut server = SaveRounds {
            asked: 5,
            completed: 5,
            ..SaveRounds::default()
        };
        let mut failed_worker = SaveRounds {
            saved: 1,
            due: Some((2, true)),
            due_at: Some(late),
            resave: true,
            ..SaveRounds::default()
        };
        server.absorb(&mut failed_worker, false);
        assert_eq!(server.due, Some((2, true)));
        assert_eq!(server.due_at, None);
        assert!(server.resave);
        assert_eq!((server.asked, server.completed), (5, 5));
        assert_eq!(failed_worker.due, None);
    }

    #[test]
    fn apply_ask_keeps_earlier_deadline_across_newer_routine_rounds() {
        let start = std::time::Instant::now();
        let first_deadline = start + std::time::Duration::from_millis(50);
        let later_deadline = start + std::time::Duration::from_millis(1500);
        let even_later = start + std::time::Duration::from_millis(1900);

        let mut rounds = SaveRounds {
            saved: 1,
            ..SaveRounds::default()
        };
        rounds.apply_ask((2, 1), Some(first_deadline));
        assert_eq!(rounds.due, Some((2, false)));
        assert_eq!(rounds.due_at, Some(first_deadline));
        assert!(rounds.is_deferred(start));

        // A newer routine round must not replace the earlier deadline with a later one.
        rounds.apply_ask((3, 1), Some(later_deadline));
        assert_eq!(rounds.due, Some((3, false)));
        assert_eq!(rounds.due_at, Some(first_deadline));
        assert!(rounds.is_deferred(start));
        assert!(!rounds.is_deferred(first_deadline));

        // Repeated newer asks still cannot push the write past the original 50 ms bound.
        rounds.apply_ask((4, 1), Some(even_later));
        assert_eq!(rounds.due, Some((4, false)));
        assert_eq!(rounds.due_at, Some(first_deadline));
        assert!(!rounds.is_deferred(first_deadline));

        // A newer ask with an earlier deadline may bring the write forward.
        let sooner = start + std::time::Duration::from_millis(10);
        rounds.apply_ask((5, 1), Some(sooner));
        assert_eq!(rounds.due, Some((5, false)));
        assert_eq!(rounds.due_at, Some(sooner));
    }

    #[test]
    #[ignore = "daily"]
    fn landed_pending_save_and_server_resave_survive_retry_failure() {
        use horizon_client::join_seq::visibility::PassLease;
        let root = tempfile::tempdir().unwrap();
        crate::game::visibility_unwind_tests::with_save_game(root.path(), |game| {
            // Simulate a failed landed region save (`due` carried from `absorb(..., false)`).
            let mut failed_worker = SaveRounds {
                saved: 1,
                due: Some((2, true)),
                due_at: Some(std::time::Instant::now() + std::time::Duration::from_secs(5)),
                ..SaveRounds::default()
            };
            game.regions.saves.asked = 2;
            game.regions.saves.completed = 2;
            game.regions.saves.flush = 2;
            game.regions.saves.absorb(&mut failed_worker, false);
            assert_eq!(game.regions.saves.due, Some((2, true)));
            assert_eq!(game.regions.saves.due_at, None);

            // While an entity pass is lifted, `try_save_region_if_due` fails and must keep `due`
            // until a later retry succeeds.
            {
                let _pass = PassLease::enter();
                assert!(matches!(
                    game.try_save_region_if_due(),
                    super::RegionSaveStep::Failed(_)
                ));
                assert_eq!(game.regions.saves.due, Some((2, true)));
                // Standalone `write_crossed_entities` also defers into the pending `due` save.
                game.regions.saves.resave = true;
                game.write_crossed_entities();
                assert_eq!(game.regions.saves.due, Some((2, true)));
            }
            assert!(matches!(
                game.try_save_region_if_due(),
                super::RegionSaveStep::Ok
            ));
            assert_eq!(game.regions.saves.due, None);
            assert!(!game.regions.saves.resave);

            // A standalone server-game `write_crossed_entities` failure keeps `resave = true`
            // and succeeds once the record that could not be encoded is replaced.
            let mut item = horizon_client::entities::ItemEntity {
                attachment_lifetime: Default::default(),
                fall_distance: 0.0,
                random: horizon_core::random::EntityRandom::own(
                    horizon_core::random::LegacyRandom::new(0),
                ),
                rotation: [0.0, 0.0],
                join: Default::default(),
                section_order: 0,
                no_gravity: true,
                id: 12345,
                thrower: None,
                target: None,
                stack: horizon_client::items::ItemStack::new("minecraft:diamond", 1),
                health: 5,
                destroyed: false,
                fire_ticks: 0,
                position: crate::game::Vec3::new(2.0, 64.0, 2.0),
                previous: crate::game::Vec3::new(2.0, 64.0, 2.0),
                velocity: crate::game::Vec3::ZERO,
                on_ground: false,
                vertical_collision: false,
                horizontal_collision: false,
                age: 0,
                pickup_delay: 40,
                bob_offset: 0.0,
                ticks: 0,
                needs_sync: false,
                stuck: crate::game::Vec3::ZERO,
                was_touching_water: false,
                support: Default::default(),
                size_answer: None,
                last_move: None,
            };
            item.stack
                .data_mut()
                .set_other("minecraft:custom_data", Some(Tag::End));
            game.dropped.push(item);
            game.regions.saves.resave = true;
            game.write_crossed_entities();
            assert!(game.regions.saves.resave);

            game.dropped[0].stack.extra = None;
            game.write_crossed_entities();
            assert!(!game.regions.saves.resave);
            game.save.flush_durable().unwrap();
            assert!(
                !game.save.load_entities(0, 0).is_empty(),
                "retried crossed-entity save must persist entity to disk"
            );
        });
    }
}
