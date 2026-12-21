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
            self.due = match (self.due, other.due) {
                (Some((r1, f1)), Some((r2, f2))) => Some((r1.max(r2), f1 || f2)),
                (Some(d), None) | (None, Some(d)) => Some(d),
                (None, None) => None,
            };
            if max_saved > min_saved {
                let due_round = self.due.map_or(max_saved, |(r, _)| r.max(max_saved));
                let due_flush =
                    self.due.is_some_and(|(_, f)| f) || self_saved_flush || other_saved_flush;
                self.due = Some((due_round, due_flush));
            }
            self.resave |= other.resave;
            self.last_save_error = None;
        } else {
            // Landing back into the server game: keep any pending resave without clobbering the
            // server's own `asked`/`completed` counters.
            self.resave |= other.resave;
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
        } else {
            self.saved = parent.completed;
            self.saved_flush = parent.completed > 0 && parent.flush == parent.completed;
        }
    }
}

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

    /// A region's game: the server's [`Game::save_ask`] taken in, run at the end of its next tick.
    pub(super) fn take_save_ask(&mut self, (asked, flush): (u64, u64)) {
        let mine = &mut self.regions.saves;
        if asked > mine.saved {
            let flush = flush > mine.saved || mine.due.is_some_and(|(_, f)| f);
            mine.due = Some((asked, flush));
        }
    }

    /// Posts the current save ask to every non-stopped resident region across all levels. When
    /// `wait` is true (`save-all flush`), waits boundedly until every active region finishes that
    /// save round (or fails / is abandoned / times out). Periodic autosaves (`wait == false`)
    /// stay fire-and-forget.
    pub(super) fn dispatch_region_save_ask(&mut self, wait: bool) {
        let save = self.save_ask();
        if save.0 == 0 {
            return;
        }
        for set in self.regions.resident.values_mut() {
            for slot in &mut set.games {
                if slot.stopped {
                    continue;
                }
                if save.0 > slot.save_sent {
                    slot.save_sent = save.0;
                    slot.post(move |w| w.take_save_ask(save));
                }
            }
        }
        if wait {
            self.wait_for_region_saves(save.0);
        }
    }

    /// Boundedly waits for every non-stopped resident region across all levels to complete save
    /// round `target_round` (bounded by the region watchdog limit). Logs a warning naming any
    /// region that failed, went away, or did not finish in time, without spinning on failed slots.
    pub(super) fn wait_for_region_saves(&mut self, target_round: u64) {
        let deadline = std::time::Instant::now() + super::region_cell::hang_limit();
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
                        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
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
            if pending.is_empty() {
                return;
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
                return;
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

    /// Attempts the region's due save and reports whether it succeeded, was abandoned, or failed.
    pub(super) fn try_save_region_if_due(&mut self) -> RegionSaveStep {
        if !self.region_write_allowed() {
            return RegionSaveStep::Abandoned;
        }
        let Some((round, flush)) = self.regions.saves.due else {
            return RegionSaveStep::Ok;
        };
        match self.save_region(flush) {
            Ok(()) => {
                if !self.region_write_allowed() {
                    return RegionSaveStep::Abandoned;
                }
                self.regions.saves.saved = round;
                self.regions.saves.saved_flush = flush;
                self.regions.saves.due = None;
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
        let saves = &self.regions.saves;
        let flush = if self.regions.worker {
            if saves.due.is_some() {
                return;
            }
            saves.saved_flush
        } else {
            saves.completed > 0 && saves.flush == saves.completed
        };
        let written = self.save_entities(false).and_then(|()| {
            if !self.region_write_allowed() {
                return Err(RegionAbandoned.into());
            }
            if flush {
                self.save.flush_durable()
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
            if self.regions.worker {
                let saves = &mut self.regions.saves;
                saves.due = Some((saves.saved, flush));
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
        self.stop_players.get_or_insert_default();
        self.stop_pearls_taken.clear();
        self.native_players_leaving();
        self.save_leaving_guests();
        // A region has a recorder of its own: its open alert windows are made here, while the
        // server's writer still takes them.
        self.lan_recorder_stop();
        let autosave_err = self.finish_player_autosaves(true).err();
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
        if let Err(e) = self.save_level_pass_inner(true, true, true, true, true) {
            if is_region_abandoned_err(&*e) || !self.region_write_allowed() {
                return Ok(());
            }
            log::error!(
                "a region of {} did not save at the stop: {e}",
                self.dim.id()
            );
            save_err = Some(e);
        }
        if self.region_write_allowed() {
            self.save_region_level_data();
        }
        let failed = (self.stop_players.iter().flatten())
            .filter(|(_, state)| matches!(state, super::lan::StopSave::Failed { .. }))
            .count();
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
        self.save_region_players()?;
        Ok(())
    }

    /// `PlayerList.saveAll` for the players a region holds: each one's file, statistics and advancements, as the
    /// server's save does for its own (`save_game_metadata`). Waited for, so that a later write of a player
    /// handed to another region is never overtaken by this one.
    fn save_region_players(&mut self) -> Result<()> {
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
            self.save_connected_guest_statistics(host);
            for guest in host.hub.guests.iter() {
                if !self.region_write_allowed() {
                    return Ok(());
                }
                if host.play.contains_key(&guest.conn) {
                    self.save_guest_advancements(host, guest);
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
        assert_eq!(a.due, Some((7, true)), "merged due is max round and OR flush");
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
}
