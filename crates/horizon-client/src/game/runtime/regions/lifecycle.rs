//! Away-player queries, chat/packet routing, and landing/stopping resident regions.

use super::*;

impl Game<'_> {
    /// A night skip's wake-up request that no region took (it came after their start) wakes the players now home.
    pub(super) fn wake_returned_guests(&mut self) {
        let dim_id = self.dim.id();
        if self
            .lan
            .as_mut()
            .is_some_and(|h| h.hub.take_wake_request(dim_id))
        {
            self.wake_guests();
        }
    }

    /// The players native mods can see: those away in a resident region, as it last reported them.
    pub(in crate::game) fn away_server_players(&self) -> impl Iterator<Item = &AwayPlayer> {
        self.regions
            .resident
            .values()
            .flat_map(|set| set.games.iter())
            .flat_map(|s| s.players.iter())
    }

    /// The players away in a resident region, for `server-status`, as the region last reported them.
    pub(in crate::game) fn away_status_players(&self) -> impl Iterator<Item = &AwayStatus> {
        self.regions
            .resident
            .values()
            .flat_map(|set| set.games.iter())
            .flat_map(|s| s.status.iter())
    }

    /// The chunks and entities the resident regions of level `dim` hold, as they last reported them: what the
    /// level in place lacks for `server-status` while they are away.
    pub(in crate::game) fn resident_totals(&self, dim: Dim) -> (usize, usize) {
        self.regions
            .resident
            .get(&dim)
            .into_iter()
            .flat_map(|set| set.games.iter())
            .fold((0, 0), |(c, e), s| (c + s.chunks, e + s.entities))
    }

    /// Queues `packet` for a player away in a region, for its next tick; false when `uuid` is not away.
    /// `horizon_only`: only a Horizon client gets it.
    pub(in crate::game) fn queue_for_away(
        &mut self,
        uuid: u128,
        packet: horizon_protocol::packets::play::Clientbound,
        horizon_only: bool,
    ) -> bool {
        let away = self.away_server_players().any(|player| player.uuid == uuid);
        if away {
            // Never dropped: they wait for the region's next tick or for its landing.
            self.regions.away_out.push((uuid, packet, horizon_only));
        }
        away
    }

    /// Carries the chat lines players said to the players who were not there: a line a region's hub relayed to its
    /// own players goes to the server's own players and to every other resident region, for its next tick; a line
    /// the server's hub relayed while regions were out goes to every region. `mine` is the resident set being
    /// ticked, which is not among `self.regions.resident`.
    pub(super) fn route_region_chat(&mut self, mine: Option<&mut ResidentSet>) {
        // (the region it was said in, 0 for the server's hub; the line)
        let mut lines: Vec<(u64, horizon_client::lan::hub::chat::RegionChat)> = Vec::new();
        if let Some(host) = self.lan.as_mut() {
            lines.extend(host.hub.region_chat_out.drain(..).map(|l| (0, l)));
        }
        let mut sets: Vec<&mut ResidentSet> = Vec::new();
        sets.extend(mine);
        sets.extend(self.regions.resident.values_mut());
        for set in &mut sets {
            for slot in &mut set.games {
                let uid = slot.uid;
                lines.extend(slot.chat.drain(..).map(|l| (uid, l)));
                if let Some(shell) = slot.game.as_mut().and_then(|w| w.lan.as_mut()) {
                    lines.extend(shell.hub.region_chat_out.drain(..).map(|l| (uid, l)));
                }
            }
        }
        if lines.is_empty() {
            return;
        }
        for (origin, line) in &lines {
            if *origin != 0
                && let Some(host) = self.lan.as_mut()
            {
                host.hub.deliver_chat(line);
            }
        }
        let lines = Arc::new(lines);
        for slot in sets.iter_mut().flat_map(|set| set.games.iter_mut()) {
            let uid = slot.uid;
            let lines = Arc::clone(&lines);
            slot.post(move |w| {
                if let Some(shell) = w.lan.as_mut() {
                    for (_, line) in lines.iter().filter(|(o, _)| *o != uid) {
                        shell.hub.deliver_chat(line);
                    }
                }
            });
        }
    }

    /// What was queued for players who are home now goes out.
    pub(super) fn deliver_away_out_home(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        self.regions.away_out.retain(|(uuid, packet, horizon)| {
            let Some(g) = host.hub.guests.iter().find(|g| g.placed && g.uuid == *uuid) else {
                return true;
            };
            if !*horizon || g.brand == "horizon" {
                host.hub.send_to(g.conn, packet);
            }
            false
        });
    }

    /// How many entities the level in place holds now, with those lent to its resident regions (as a region holds
    /// them when the server's thread holds its game, as it last reported them otherwise). Only this level's:
    /// another level's regions hold entities this level's save never writes. `None` while none of its regions is
    /// out.
    #[allow(dead_code)]
    pub(in crate::game) fn entities_with_residents(&self) -> Option<usize> {
        let set = self
            .regions
            .resident
            .get(&self.dim)
            .filter(|set| !set.games.is_empty())?;
        let lent: usize = set
            .games
            .iter()
            .map(|s| {
                s.game
                    .as_ref()
                    .map_or(s.entities, |w| w.live_entity_ids().len())
            })
            .sum();
        Some(self.live_entity_ids().len() + lent)
    }

    /// Whether region multithreading or region state is active for this game.
    /// When false (single-threaded mode with `[regions]` off), live saves skip region entity
    /// reconciliation and inventory scans completely for zero overhead.
    pub(in crate::game) fn regions_active(&self) -> bool {
        self.regions.worker
            || self.regions_hold_levels()
            || self.streaming.lent.is_some()
            || self.regions.crossing.has_parcels()
            || self.regions.crossing.adopted.load(Ordering::Relaxed) > 0
            || region_threads_on()
    }

    /// Whether any non-stopped resident region currently holds part of a level.
    pub(in crate::game) fn has_active_resident_regions(&self) -> bool {
        !self.regions.worker
            && self
                .regions
                .resident
                .values()
                .any(|set| set.games.iter().any(|s| !s.stopped))
    }

    /// Whether chunk `key` is owned by another resident region (so this game must not write its
    /// entity file or count its entities as this game's own responsibility). A chunk the server's game holds in
    /// a region's ground is the server's until it has unloaded and saved it: the region reads it from disk then,
    /// so entities left out of that save came back as they were saved before, beside the ones the server handed
    /// over.
    pub(in crate::game) fn chunk_owned_by_other_region(&self, key: (i32, i32)) -> bool {
        if self.regions.worker {
            self.regions.link.as_ref().is_some_and(|link| {
                link.shared
                    .map
                    .owner_of_chunk(key)
                    .is_some_and(|o| o.id != link.id)
            })
        } else {
            let set = self.regions.resident.get(&self.dim);
            // The owner first: a region that claims the section between the two reads is only seen to hold it
            // where its claim is seen to be unanswered too, and only this thread answers.
            let taken = self
                .streaming
                .lent
                .as_deref()
                .is_some_and(|lent| lent.contains(&key))
                || set.is_some_and(|set| !set.shared.server_owns(key));
            #[cfg(test)]
            ownership_tests::meanwhile();
            taken && !set.is_some_and(|set| set.shared.server_holds(key))
        }
    }

    /// The ids of the resident regions of every level: where a command that reaches every region sends its tasks.
    pub(in crate::game) fn live_region_ids(&self) -> Vec<crate::game::region_map::RegionId> {
        self.regions
            .resident
            .values()
            .flat_map(|set| set.games.iter())
            .map(|s| s.uid)
            .collect()
    }

    /// Whether a region has been in one tick for a while ([`RegionCell::hangs`](crate::game::region_cell::RegionCell::hangs)).
    pub(in crate::game) fn a_region_hangs(&self) -> bool {
        (self.regions.resident.values()).any(|set| set.games.iter().any(|s| s.cell.hangs()))
    }

    /// Whether resident regions hold part of a level now (on their threads or home between ticks).
    pub(in crate::game) fn regions_hold_levels(&self) -> bool {
        !self.regions.worker
            && self
                .regions
                .resident
                .values()
                .any(|set| !set.games.is_empty())
    }

    /// Whether `dim` has resident regions (lent players, entities and chunks).
    pub(in crate::game) fn level_has_residents(&self, dim: Dim) -> bool {
        self.regions
            .resident
            .get(&dim)
            .is_some_and(|set| !set.games.is_empty())
    }

    /// `/tick freeze`: a region ticks on its own schedule and hears of the server's clock only at its turn, so the
    /// level's come home for a frozen tick. The server's thread then holds the world still, and loads the ground
    /// and answers the players that join, until the level is split again.
    pub(in crate::game) fn land_frozen_level(&mut self) {
        if self.level_has_residents(self.dim) {
            self.regions.prof.landed_because("a frozen level");
            self.land_level_residents();
        }
    }

    /// The resident regions of the level being ticked back.
    pub(super) fn land_level_residents(&mut self) {
        let dim = self.dim;
        if let Some(set) = self.regions.resident.remove(&dim) {
            self.land_resident_set(set);
        }
    }

    /// Every resident region of every level back (before a save or a stop).
    pub(in crate::game) fn land_residents(&mut self) {
        let home = self.dim;
        let dims: Vec<Dim> = self.regions.resident.keys().copied().collect();
        for dim in dims {
            if dim != self.dim && self.enter_level(dim).is_err() {
                continue;
            }
            if let Some(set) = self.regions.resident.remove(&dim) {
                self.land_resident_set(set);
            }
        }
        if self.dim != home {
            let _ = self.enter_level(home);
        }
    }

    /// Land any resident regions belonging to `dims` back into their levels, leaving other
    /// dimensions' resident regions untouched.
    pub(in crate::game) fn land_regions_for_dims(&mut self, dims: &[Dim]) {
        let home = self.dim;
        for &dim in dims {
            if !self.regions.resident.contains_key(&dim) {
                continue;
            }
            if dim != self.dim && self.enter_level(dim).is_err() {
                continue;
            }
            if let Some(set) = self.regions.resident.remove(&dim) {
                self.land_resident_set(set);
            }
        }
        if self.dim != home {
            let _ = self.enter_level(home);
        }
    }

    /// Release pooled spare games and off-thread reaper teardowns that may still retain
    /// `SaveDir` handles for `dims` before their terrain folders are removed.
    pub(in crate::game) fn release_region_stores_for_dims(&mut self, dims: &[Dim]) {
        let roots: Vec<std::path::PathBuf> = dims
            .iter()
            .map(|dim| horizon_client::save::dimension_dir(&self.world_root, dim.id()))
            .collect();
        self.regions.spares.drop_for_dims(dims, &roots);
        drain_reaper();
    }

    /// The stop's part of every resident region, with none brought home: each region's game is taken while it rests
    /// between two ticks and ticks no more, and its own players leave, are saved and sent away, and its part of the
    /// level is written ([`Game::stop_region`]). The sets stay resident: the server's own save writes what it holds
    /// and leaves the regions' ground to them. A region that does not come to rest within the watchdog's limit, or
    /// whose last tick failed, is let go, as the watchdog does.
    pub(in crate::game) fn stop_regions(&mut self) {
        let home = self.dim;
        self.regions.last_writes_by = None;
        let until = std::time::Instant::now() + crate::game::region_cell::hang_limit();
        let dims: Vec<Dim> = self.regions.resident.keys().copied().collect();
        let park = horizon_client::spans::startup::quiet_step("stop.regions.park");
        // Pass 1: park every worker region across every dimension, repeatedly adopting any child
        // regions born during a worker's final tick (`slot.born`) until no worker is running.
        let mut parked: Vec<(Dim, ResidentSet)> = Vec::with_capacity(dims.len());
        for dim in dims {
            if dim != self.dim && self.enter_level(dim).is_err() {
                continue;
            }
            let Some(mut set) = self.regions.resident.remove(&dim) else {
                continue;
            };
            let mut k = 0;
            loop {
                set.take_in_born();
                if k >= set.games.len() {
                    break;
                }
                match set.games[k].home(Some(until)) {
                    Ok(true) => {
                        set.take_in_born();
                        k += 1;
                    }
                    Ok(false) => {
                        self.let_region_go(&mut set, k, None, "it did not end its tick to stop")
                    }
                    Err(e) => {
                        let game = match set.games[k].cell.watch() {
                            Watch::Failed(_, game) => game,
                            _ => None,
                        };
                        self.let_region_go(&mut set, k, game, &format!("its tick failed ({e})"));
                    }
                }
            }
            parked.push((dim, set));
        }
        drop(park);
        let transfers_step = horizon_client::spans::startup::quiet_step("stop.regions.transfers");
        // Now that every worker thread is parked, drain any in-flight player transfers and
        // handoffs back into the server game so their sole live `PlayerKit` (inventory, stats,
        // advancements) is saved and disconnected by `remove_all_players` instead of stranded.
        self.take_in_travellers(&mut parked);
        drop(transfers_step);
        // The server's tasks run in the level a tick would run them in, not in the last one parked.
        if self.dim != home {
            let _ = self.enter_level(home);
        }
        self.run_tasks_left_at_the_stop(&mut parked);
        // One of them may have sent somebody on their way.
        self.take_in_travellers(&mut parked);
        let _save = horizon_client::spans::startup::quiet_step("stop.regions.save");
        // Pass 2: stop and save every parked region, merge its shutdown player-save ledger back
        // into the server's `stop_players`, and pull back any raids/fight returned on the final tick.
        for (dim, mut set) in parked {
            if dim != self.dim && self.enter_level(dim).is_err() {
                self.regions.tasks.arrivals.keep_landed();
                self.regions.resident.insert(dim, set);
                continue;
            }
            let mut workers: Vec<_> = set
                .games
                .iter_mut()
                .filter(|slot| !slot.stopped)
                .filter_map(|slot| slot.game.as_deref_mut())
                .filter(|w| w.region_write_allowed())
                .collect();
            self.stop_handover(&mut workers, &set.shared);
            for slot in &mut set.games {
                if let Some(w) = slot.game.as_deref_mut() {
                    for (_, parcel) in w.take_arrivals_by(|_, _| Some(())) {
                        self.give_arrivals(parcel);
                    }
                    let stop_res =
                        horizon_client::spans::startup::quiet_time("stop.regions.region", || {
                            w.stop_region()
                        });
                    self.stop_ledger().absorb_region(w.stop_ledger());
                    if let Err(e) = stop_res {
                        log::error!("regions: stop_region failed in {}: {e}", dim.id());
                    }
                }
                slot.stopped = true;
            }
            self.regions.resident.insert(dim, set);
            self.take_in_level_owned();
        }
        // Drain any remaining dimensions that returned raids or a dragon fight to `global.data.home`
        // (for example, a level whose last region went spent on its final tick).
        for dim in self.level_owned_home_dims() {
            if dim == self.dim || self.enter_level(dim).is_ok() {
                self.take_in_level_owned();
            }
        }
        if self.dim != home {
            let _ = self.enter_level(home);
        }
    }
}
