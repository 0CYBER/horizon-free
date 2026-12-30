//! The server's run/stop boundary, shared by integrated and dedicated servers.

use super::{Game, lan::StopSave};
use horizon_client::{Result, spans::startup};
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// A shutdown can re-enter the player save after a failed tick or a panic.
/// Borrow the existing game storage so callbacks see each completed step.
pub(super) struct StopLedger<'a> {
    writes: &'a mut Option<HashMap<u128, StopSave>>,
    pearls_taken: &'a mut HashSet<u128>,
}

impl StopLedger<'_> {
    fn reset(&mut self) {
        *self.writes = None;
        self.pearls_taken.clear();
    }

    /// The crash stop and the lifecycle's final stop share one set of results.
    pub(super) fn begin(&mut self) {
        self.writes.get_or_insert_default();
    }

    pub(super) fn begin_region(&mut self) {
        self.begin();
        self.pearls_taken.clear();
    }

    /// Only write outcomes move to the server. A player's pearls belong to
    /// the world they were taken from, even if their file has yet to be saved.
    pub(super) fn absorb_region(&mut self, region: StopLedger<'_>) {
        if let Some(writes) = region.writes.take() {
            self.writes.get_or_insert_default().extend(writes);
        }
    }

    pub(super) fn needs_pearls(&self, uuid: u128) -> bool {
        !self.pearls_taken.contains(&uuid)
    }

    pub(super) fn record_pearls(&mut self, uuid: u128) {
        if self.writes.is_some() {
            self.pearls_taken.insert(uuid);
        }
    }

    pub(super) fn record_write(&mut self, uuid: u128, saved: bool) {
        if let Some(writes) = self.writes.as_mut() {
            let result = writes.entry(uuid).or_insert(StopSave::Unsaved);
            *result = if saved {
                StopSave::Saved
            } else {
                StopSave::Failed {
                    retried: matches!(result, StopSave::Failed { .. }),
                }
            };
        }
    }
}

fn failed_writes(writes: Option<&HashMap<u128, StopSave>>) -> impl Iterator<Item = u128> {
    writes
        .into_iter()
        .flatten()
        .filter_map(|(&uuid, state)| matches!(state, StopSave::Failed { .. }).then_some(uuid))
}

impl Game<'_> {
    pub(super) fn stop_ledger(&mut self) -> StopLedger<'_> {
        StopLedger {
            writes: &mut self.stop_players,
            pearls_taken: &mut self.stop_pearls_taken,
        }
    }

    /// `MinecraftServer.runServer`'s finally: once startup begins, every exit
    /// stops and saves the server, including a failed init or tick.
    pub(in crate::game) fn run_server_lifecycle(
        &mut self,
        dedicated: bool,
        run: impl FnOnce(&mut Self, &mut bool) -> Result<()>,
    ) -> Result<()> {
        let mut startup_began = false;
        self.tick_loop_crashed = false;
        self.stop_ledger().reset();
        let run = catch_unwind(AssertUnwindSafe(|| run(self, &mut startup_began)));
        self.stop_ledger().begin();
        // A failed integrated tick returns its error after its own crash stop, which may have
        // unwound: the stop below finishes it as a crash's.
        let crashed = run.is_err() || std::mem::take(&mut self.tick_loop_crashed);
        let result = match run {
            Ok(result) => result,
            Err(payload) => {
                let message = super::dedicated::panic_message(payload.as_ref());
                log::error!("The server thread panicked: {message}");
                self.settle_interrupted_players();
                Err(format!("the server thread panicked: {message}").into())
            }
        };
        let result = if startup_began {
            let run_error = result.as_ref().err().map(ToString::to_string);
            let shutdown = self.shutdown_started_server(dedicated, crashed, run_error.as_deref());
            result.and(shutdown)
        } else {
            result
        };
        self.stop_ledger().reset();
        result
    }

    /// Vanilla's nested `stopServer` finally: a listener panic still reaches
    /// cleanup, storage release and `server_stopped`, and the error is kept.
    fn shutdown_started_server(
        &mut self,
        dedicated: bool,
        crashed: bool,
        run_error: Option<&str>,
    ) -> Result<()> {
        let mut failure: Option<String> = None;
        if let Err(payload) =
            catch_unwind(AssertUnwindSafe(|| self.native_server_stopping(dedicated)))
        {
            remember_shutdown(&mut failure, shutdown_panic(payload.as_ref()));
            self.settle_interrupted_players();
        }
        if let Some(error) = run_error {
            let error = error.to_owned();
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
                self.native_lifecycle_world_failed(&error);
                self.native_lifecycle_close_failed(&error);
            })) {
                remember_shutdown(&mut failure, shutdown_panic(payload.as_ref()));
                self.settle_interrupted_players();
            }
        }
        match catch_unwind(AssertUnwindSafe(|| {
            if dedicated {
                self.stop_dedicated(crashed)
            } else {
                self.stop_integrated(crashed)
            }
        })) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                let text = error.to_string();
                if catch_unwind(AssertUnwindSafe(|| {
                    self.native_lifecycle_close_failed(&text);
                }))
                .is_err()
                {
                    // Every catch settles, this one included, though no test can show it: a
                    // stop that returns has ended in `finish_server_save`, which sent the hub
                    // away (`lan_disconnect`), so no player can be in a turn here and none is
                    // saved after it.
                    self.settle_interrupted_players();
                }
                log::error!("Exception stopping the server: {text}");
                if failure.is_none() {
                    failure = Some(text);
                }
            }
            Err(payload) => {
                // Before any listener: the stop may have unwound inside a player's swap.
                self.settle_interrupted_players();
                let message = shutdown_panic(payload.as_ref());
                remember_shutdown(&mut failure, message.clone());
                if catch_unwind(AssertUnwindSafe(|| {
                    self.native_lifecycle_close_failed(&message);
                }))
                .is_err()
                {
                    self.settle_interrupted_players();
                }
                // A config/player callback may unwind before the stop path
                // reaches its final save. Complete that same tail, not just
                // the writes already queued, while retaining the first error:
                // the players first, then the world, as in the stop itself.
                self.save_players_after_shutdown_panic(&mut failure);
                if let Err(error) = self.finish_server_save(crashed) {
                    remember_shutdown(&mut failure, error.to_string());
                }
            }
        }
        // The order's contract: a player whose file still cannot be written keeps their last one
        // while the world is saved all the same (`save_leaving_guests` names them), and the stop
        // fails.
        let failed = self.failed_stop_saves();
        if failed > 0 {
            remember_shutdown(&mut failure, format!("player files not saved: {failed}"));
        }
        if let Err(payload) =
            catch_unwind(AssertUnwindSafe(|| self.native_server_stopped(dedicated)))
        {
            remember_shutdown(&mut failure, shutdown_panic(payload.as_ref()));
        }
        match failure {
            Some(message) => Err(message.into()),
            None => Ok(()),
        }
    }

    pub(super) fn failed_stop_saves(&self) -> usize {
        failed_writes(self.stop_players.as_ref()).count()
    }

    /// The stop failures among `uuids` only: a save is judged by the players it
    /// covered, so a departed player's failed stop write does not fail later saves.
    pub(super) fn failed_stop_saves_among(&self, uuids: &[u128]) -> usize {
        failed_writes(self.stop_players.as_ref())
            .filter(|uuid| uuids.contains(uuid))
            .count()
    }

    /// `PlayerList.removeAll` and the shutdown kick, in vanilla's order: an integrated
    /// server first tears down its published state (`stop_serving`, which
    /// `finish_server_save` repeats idempotently), then every player earns the leave
    /// stat and is saved — their file with the vehicle they alone ride, their ender
    /// pearls and their records, via `save_leaving_guests` — and only then is every
    /// guest kicked with `server_shutdown`. No player file is written after this:
    /// the world's save follows in `finish_server_save`, and the transport close
    /// (`lan_disconnect`) ends it. Returns whether a guest came in over the network
    /// (not the owner's memory connection), for the integrated stop's flush wait;
    /// the dedicated stop waits unconditionally after the recorder instead.
    pub(in crate::game) fn remove_all_players(&mut self, unpublish: bool) -> bool {
        if unpublish {
            // IntegratedServer.stopServer: teardownPublishedState.
            self.stop_serving();
        }
        startup::quiet_time("stop.players.stats", || self.award_leave_game_to_all());
        startup::quiet_time("stop.players.save", || self.save_leaving_guests());
        let _step = startup::quiet_step("stop.players.kick");
        let mut has_remote = false;
        if let Some(host) = self.lan.as_mut() {
            has_remote = host.hub.guests.iter().any(|g| g.conn != 0);
            let conns: Vec<u32> = host.hub.guests.iter().map(|g| g.conn).collect();
            for conn in conns {
                host.hub.kick(
                    conn,
                    horizon_protocol::text::translatable(
                        "multiplayer.disconnect.server_shutdown",
                        &[],
                    ),
                );
            }
        }
        has_remote
    }

    /// `PlayerList.removeAll` again after the stop unwound, perhaps before it: the players hear
    /// they leave, earn the leave stat and are saved before the world (a player the stop saved
    /// is skipped, one whose file could not be written is tried again if the stop has not yet,
    /// an unplaced one is not saved). Each step runs even if one before it panics, and a panic
    /// marks the players it interrupted, as a crash does.
    fn save_players_after_shutdown_panic(&mut self, failure: &mut Option<String>) {
        let steps: [fn(&mut Self); 3] = [
            Self::native_players_leaving,
            Self::award_leave_game_to_all,
            Self::save_leaving_guests,
        ];
        for step in steps {
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| step(self))) {
                remember_shutdown(failure, shutdown_panic(payload.as_ref()));
                self.settle_interrupted_players();
            }
        }
    }

    /// The one step after every panic a server's run or stop catches (`keep_interrupted_players`),
    /// taken before any other player is touched: a panic, in the tick or in a callback, can stop
    /// inside a player's swap.
    pub(in crate::game) fn settle_interrupted_players(&mut self) {
        if let Some(warning) = self.keep_interrupted_players() {
            log::warn!("{warning}");
        }
    }

    /// Before a crash's save. A turn the panic ended has written its state back to the
    /// player's record (`in_entered_turn`), and a place that lifts the hub out of the game
    /// puts it back (`with_lan_lifted`): every player is saved with the world, from the same
    /// moment, so what they moved between the two is in exactly one save.
    ///
    /// The limit: a panic inside a swap itself (`enter_guest_at`, `leave_guest`) leaves a
    /// record that holds another state. That player (still swapped in, `lan_acting`; displaced,
    /// `lan_guest_swaps`; or left open inside such a turn, `lan_interrupted_turns`) is unplaced,
    /// so `save_guest` skips them, and keeps their last saved file while the world is saved
    /// newer: what they moved since is in both saves or in neither. A hub lost to a panic in a
    /// place that lifts it without `with_lan_lifted` does that to every player. Returns the
    /// warning to log.
    pub(in crate::game) fn keep_interrupted_players(&mut self) -> Option<&'static str> {
        let interrupted: Vec<u32> = self
            .lan_acting
            .into_iter()
            .chain(self.lan_guest_swaps.iter().copied())
            .chain(self.lan_interrupted_turns.drain(..))
            .collect();
        if self.lan.is_none() {
            self.keep_owner_files = true;
            return Some(
                "The panic interrupted the network tick: players are not saved, only the world",
            );
        }
        self.unplace_displaced(&interrupted);
        (!interrupted.is_empty()).then_some(
            "The panic interrupted a player's turn: that player keeps the last saved file",
        )
    }

    /// Takes the players `displaced` names, whose records hold another state, out of play:
    /// unplaced, so no lookup finds them and no save writes them, and the owner's files (their
    /// stats, advancements and level.dat's player) kept if the owner is one of them.
    pub(in crate::game) fn unplace_displaced(&mut self, displaced: &[u32]) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let owner = host.owner.as_ref().map(|o| o.uuid);
        for &conn in displaced {
            let _ = host.hub.guests.update_connection(conn, |guest| {
                guest.placed = false;
                if Some(guest.uuid) == owner {
                    self.keep_owner_files = true;
                }
            });
        }
    }

    /// Complete teardown even if freeing beds or the final save fails. A failed
    /// open must never overwrite a world the server did not successfully adopt.
    /// The session lock is not that marker: it is installed before the prepared
    /// level, so tag reads work, and a save in that gap would write the placeholder.
    pub(super) fn finish_server_save(&mut self, crashed: bool) -> Result<()> {
        // A worker that panicked cannot finish its decoration, finishing,
        // light-view or save job, and the save below waits for the jobs in
        // flight (`Streaming::prepare_save(wait = true)`): stop every level's
        // generation and give up on the jobs out first, so the crash hook's
        // 30 s write the world instead of waiting for work that will never
        // finish (`dedicated::EmergencyStop`, `Interface::stop_now`).
        if self.stopped_by_a_crash() {
            self.streaming.abort_generation_for_a_crash();
            self.levels.abort_parked_generation_for_a_crash();
        }
        // IntegratedServer.teardownPublishedState must happen even if an
        // earlier callback panicked.
        startup::quiet_time("stop.stop_serving", || self.stop_serving());
        let free_beds = startup::quiet_step("stop.free_beds");
        let mut result = match catch_unwind(AssertUnwindSafe(|| {
            if crashed {
                Ok(())
            } else {
                self.free_player_beds()
            }
        })) {
            Ok(result) => result,
            Err(payload) => {
                self.settle_interrupted_players();
                Err(shutdown_panic(payload.as_ref()).into())
            }
        };
        drop(free_beds);
        let save_game = startup::quiet_step("stop.save_game");
        let saved = match catch_unwind(AssertUnwindSafe(|| {
            if self.world_adopted && self.session_lock.is_some() {
                self.save_game_for_shutdown_if_storage_healthy().map(drop)
            } else {
                Ok(())
            }
        })) {
            Ok(result) => result,
            Err(payload) => {
                self.settle_interrupted_players();
                Err(shutdown_panic(payload.as_ref()).into())
            }
        };
        result = result.and(saved);
        drop(save_game);
        let lan_close = startup::quiet_step("stop.lan_disconnect");
        // The players were saved before the world, and no player's file is written after it:
        // the sharing ends and the guests are sent away without another save.
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| self.friends_lan_closed())) {
            let message = shutdown_panic(payload.as_ref());
            if result.is_ok() {
                result = Err(message.into());
            }
        }
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| self.lan_disconnect(false)))
            && result.is_ok()
        {
            result = Err(shutdown_panic(payload.as_ref()).into());
        }
        drop(lan_close);
        let flush = startup::quiet_step("stop.flush_durable");
        match catch_unwind(AssertUnwindSafe(|| self.save.flush_durable())) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                if result.is_ok() {
                    result = Err(error);
                }
            }
            Err(payload) => {
                let message = shutdown_panic(payload.as_ref());
                if result.is_ok() {
                    result = Err(message.into());
                }
            }
        }
        drop(flush);
        let _closed = startup::quiet_step("stop.close_world");
        if result.is_ok()
            && let Err(payload) =
                catch_unwind(AssertUnwindSafe(|| self.native_lifecycle_world_closed()))
        {
            result = Err(shutdown_panic(payload.as_ref()).into());
        }
        if let Err(error) = self.world_writes.flush() {
            log::warn!("Horizon: an autosave's level.dat did not reach the disk: {error}");
        }
        self.world_writes.clear_error();
        self.session_lock = None;
        super::cauldron_interactions::clear();
        self.clear_world_parts();
        self.world_adopted = false;
        result
    }
}

fn shutdown_panic(payload: &(dyn std::any::Any + Send)) -> String {
    format!(
        "the server shutdown panicked: {}",
        super::dedicated::panic_message(payload)
    )
}

fn remember_shutdown(failure: &mut Option<String>, message: String) {
    log::error!("{message}");
    if failure.is_none() {
        *failure = Some(message);
    }
}

#[cfg(test)]
#[path = "server_lifecycle_tests.rs"]
mod tests;
