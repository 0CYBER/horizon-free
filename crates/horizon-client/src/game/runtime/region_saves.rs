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

/// The saves the server asked of its regions, and where a region stands with them.
#[derive(Default)]
pub(super) struct SaveRounds {
    /// The server's game: the last save it asked of the regions, and the last that asked for the chunks to be on
    /// disk when it ends (`save-all flush`, a save that waits).
    asked: u64,
    flush: u64,
    /// A region's game: the save it was asked for and has not run yet (with whether it waits for the disk), and
    /// the last one it ran.
    pub(super) due: Option<(u64, bool)>,
    pub(super) saved: u64,
    /// A region's game: whether the last round it ran waited for the disk.
    saved_flush: bool,
    /// Entities taken in from a parcel the last round this game wrote left out: written again
    /// ([`Game::write_crossed_entities`]).
    pub(super) resave: bool,
}

impl Game<'_> {
    /// Asks every resident region for a save of its own part, with its chunks on disk when it ends if `durable`.
    pub(super) fn ask_regions_to_save(&mut self, durable: bool) {
        let saves = &mut self.regions.saves;
        saves.asked += 1;
        if durable {
            saves.flush = saves.asked;
        }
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

    /// A region's game, at the end of its tick on its own thread: the save it was asked for, if any. A region the
    /// watchdog let go writes nothing: its chunks are read again from disk.
    pub(super) fn save_region_if_due(&mut self) {
        if self.region_abandoned() {
            return;
        }
        let Some((round, flush)) = self.regions.saves.due else {
            return;
        };
        match self.save_region(flush) {
            Ok(()) => {
                self.regions.saves.saved = round;
                self.regions.saves.saved_flush = flush;
                self.regions.saves.due = None;
                // The parcels held for this round are taken in now that it is written without them.
                self.release_held_parcels();
            }
            Err(e) => log::warn!(
                "a region of {} did not save, tried again after its next tick: {e}",
                self.dim.id()
            ),
        }
    }

    /// The last save round this game's write holds what it holds: a region's own last save; the server's game
    /// writes its part of a round when it asks for it.
    pub(super) fn save_round_written(&self) -> u64 {
        let saves = &self.regions.saves;
        if self.regions.worker {
            saves.saved
        } else {
            saves.asked
        }
    }

    /// The entities this game holds, written again because a parcel taken in brought entities the last round it
    /// wrote left out (region_saves.rs). A region with a save due writes them in it at the end of this tick.
    pub(super) fn write_crossed_entities(&mut self) {
        if !std::mem::take(&mut self.regions.saves.resave) || self.region_abandoned() {
            return;
        }
        let saves = &self.regions.saves;
        let flush = if self.regions.worker {
            if saves.due.is_some() {
                return;
            }
            saves.saved_flush
        } else {
            saves.asked > 0 && saves.flush == saves.asked
        };
        let written = self
            .save_entities(false)
            .and_then(|()| if flush { self.save.flush() } else { Ok(()) });
        if let Err(e) = written {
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
    pub(super) fn stop_region(&mut self) {
        if self.region_abandoned() {
            return;
        }
        self.native_players_leaving();
        self.save_leaving_guests();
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
        if let Err(e) = self.save_level_pass(true, true, true) {
            log::error!(
                "a region of {} did not save at the stop: {e}",
                self.dim.id()
            );
        }
        self.save_region_level_data();
    }

    /// A region's own save: its chunks and entities (`save_level_pass`, which leaves the level's data to the
    /// server), the raids and the dragon fight it owns, and the players it holds.
    fn save_region(&mut self, flush: bool) -> Result<()> {
        self.save_level_pass(false, flush, true)?;
        self.save_region_level_data();
        self.save_region_players();
        Ok(())
    }

    /// `PlayerList.saveAll` for the players a region holds: each one's file, statistics and advancements, as the
    /// server's save does for its own (`save_game_metadata`). Waited for, so that a later write of a player
    /// handed to another region is never overtaken by this one.
    fn save_region_players(&mut self) {
        if !self.is_dedicated_server() {
            return;
        }
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.guests.update_all(|g| {
            if g.placed {
                self.player_autosaves.enqueue(g, &self.world_root);
            }
        });
        if let Some(host) = self.lan.as_ref() {
            self.save_connected_guest_statistics(host);
            for guest in host.hub.guests.iter() {
                if host.play.contains_key(&guest.conn) {
                    self.save_guest_advancements(host, guest);
                }
            }
        }
        let _ = self.finish_player_autosaves(true);
    }
}
