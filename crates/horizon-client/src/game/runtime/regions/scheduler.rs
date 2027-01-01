//! Server-side region scheduling, resident turns, watchdog, and region teardown.

use super::*;
use crate::game::initial_spawn::SpawnWait;

/// Whether the level's world phases run by regions on threads of their own. Off unless asked for by name:
/// `HORIZON_REGIONS=1` (`[regions] enabled = true` in `server.toml` sets it; `0` or unset is off), so the generic
/// parallel tick setting never splits a world. It also needs the parallel tick on (`HORIZON_PARALLEL_TICK=0`
/// keeps every tick serial) and `HORIZON_REGION_THREADS=0` turns it off.
pub(in crate::game) fn region_threads_on() -> bool {
    #[cfg(test)]
    if tests::REGIONS_FORCED.with(std::cell::Cell::get) {
        return true;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("HORIZON_REGIONS").is_ok_and(|v| matches!(v.trim(), "1" | "on" | "true"))
            && std::env::var("HORIZON_REGION_THREADS").map_or(true, |v| v.trim() != "0")
    }) && horizon_client::parallel::parallel_tick() > 0
}

impl Game<'_> {
    /// The world phases of this tick by regions, on threads of their own. With players in two or more separate
    /// areas of the level, it is split into regions: each region's chunks, entities and players move into a
    /// region game that keeps them (a resident region) and ticks them on a thread of its own, its players' packets
    /// and network turn included. They stay there, splitting and merging by themselves: nothing in ordinary
    /// play (chat, commands, joins, leaves, deaths, saves) brings a region home; only closing the world and
    /// the save on exit land them. The serial phases that follow always run, on what this thread still holds:
    /// what no region owns, and the whole level in a tick the regions are back (regions off, or every level
    /// landed).
    pub(in crate::game) fn tick_world_regions(&mut self) -> Result<()> {
        if self.regions.worker {
            return Ok(());
        }
        // The raids and the fight its regions gave up, with or without a region left to ask for them.
        self.take_in_level_owned();
        // Entities regions handed to this level while another was in place, and its mobs' far references.
        self.adopt_waiting_parcels();
        // Retry any landed region save obligation or crossed-entity resave that failed earlier.
        self.retry_pending_landed_saves();
        self.resolve_far_refs();
        // The global tick: what the regions sent since, applied to the level before it ticks.
        if region_threads_on() {
            self.record_home_census();
            self.tick_global();
            // The dead players regions handed over to respawn in another level, who died in this one.
            self.deliver_respawn_handoffs();
            // A player away in a region who logged in again; the server's lists as changed since.
            self.kick_away_duplicates();
            self.reconcile_server_lists();
        }
        // The server's own ids come from the shared pool whenever its block runs low, whichever level ticks and
        // split or not: a level that is never split (the End) spawning past its block would hand out the ids
        // the region games of other levels are about to take.
        if self.regions.entity_id_end != 0
            && let Some(pool) = self.regions.entity_pool.clone()
        {
            self.refill_entity_ids(&pool);
        }
        if !region_threads_on() {
            // The parallel tick went off with regions out: they come back, or their chunks, entities and players
            // stay frozen away from the server.
            self.land_level_residents();
            return Ok(());
        }
        let dim = self.dim;
        let entered = std::time::Instant::now();
        // `/tick step` counts the ticks it runs; a region on its own schedule would not. A step that arrives with
        // the freeze finds the regions still out.
        if self.clock.frozen() {
            self.land_frozen_level();
            return Ok(());
        }
        if let Some(set) = self.regions.resident.remove(&dim) {
            self.regions.prof.note_resident();
            // What the server's own tick left in ground a resident region owns goes to that region, and the chunks
            // it still holds there are kept from the region's streamer until its own has unloaded them.
            self.hand_off_strays(Some(&set.shared));
            self.route_portal_arrivals(Some(&set.shared));
            self.route_end_gateway_arrivals(Some(&set.shared));
            set.shared
                .set_server_held(self.world.chunks.keys().copied());
            if let Some(set) = self.resident_turn(set, false) {
                // They tick on their own threads, on their own schedules: nothing here waits for them.
                self.regions.resident.insert(dim, set);
            }
            // Landed whole (something needs the server's thread): the level ticks on this thread, and is split
            // again at the start of the next tick.
            return Ok(());
        }
        // A player a command or a native mod just sent to another level waits for the server's hand to move them
        // (`run_level_teleports`, later in this tick): lent to a region now, they would not be found and the
        // teleport would be lost. The same for a portal trip whose vehicle waits in a parked level on this
        // thread (`arrive_vehicle`). The level is split again once they have run.
        if !self.level_teleports.is_empty() || self.has_parked_vehicle_trip(dim) {
            return Ok(());
        }
        let Some(host) = self.lan.as_ref() else {
            return Ok(());
        };
        let view = host.hub.config.view_distance.clamp(2, 32);
        let players: Vec<(i32, i32)> = host
            .hub
            .guests
            .iter()
            .filter(|g| host.hub.here(g) && !g.is_virtual_operator())
            .map(|g| {
                (
                    (g.position[0].floor() as i32) >> 4,
                    (g.position[2].floor() as i32) >> 4,
                )
            })
            .collect();
        if players.len() < 2 {
            self.regions.spares.set_initial_demand(0);
            return Ok(());
        }
        // A raid's area and the End's island in its fight stay whole in one region.
        if self.dimension_type().has_ender_dragon_fight && self.holds_fight() {
            self.load_fight();
        }
        let mut laps = SplitLaps::new("split");
        let anchors = self.level_anchors();
        let levels = self.tickets.levels();
        let ticking = self
            .world
            .chunks
            .keys()
            .copied()
            .filter(|&(x, z)| levels.block_ticking(x, z));
        // One chunk wider than a player's view: a player standing still
        // never counts as having left its region.
        let regions = Regions::with_anchors(ticking, &players, view + 1, &anchors);
        if regions.count < 2 {
            self.regions.spares.set_initial_demand(0);
            return Ok(());
        }
        static LAST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        if LAST.swap(regions.count, Ordering::Relaxed) != regions.count {
            log::info!(
                "ticking {} regions for {} players",
                regions.count,
                players.len()
            );
        }
        laps.lap("cut");
        // Games for the regions: made on demand, kept for the next ticks.
        self.regions.spares.set_initial_demand(regions.count);
        self.collect_region_games();
        let have = self.regions.spares.len();
        if have < regions.count {
            // Not enough games yet: they are made meanwhile, and this tick runs as one.
            let coming = self.regions.factory.len();
            let wanted = (regions.count - have).saturating_sub(coming).min(4);
            if wanted > 0 {
                self.request_region_games(wanted);
            }
            return Ok(());
        }
        self.regions.spares.set_initial_demand(0);
        let games: Vec<Box<Game<'static>>> = (0..regions.count)
            .filter_map(|_| self.regions.spares.take())
            .collect();
        let pool = Arc::clone(
            self.regions
                .entity_pool
                .get_or_insert_with(|| Arc::new(AtomicU32::new(self.next_entity + 1))),
        );
        if self.regions.entity_id_end == 0 {
            self.regions.entity_id_end = self.next_entity;
        }
        self.refill_entity_ids(&pool);
        laps.lap("games");
        // Each region's players, by connection, split off once.
        let region_of_conn: HashMap<u32, usize> = self
            .lan
            .as_ref()
            .map(|h| {
                h.hub
                    .guests
                    .iter()
                    .filter(|g| h.hub.here(g) && !g.is_virtual_operator())
                    .filter_map(|g| {
                        let chunk = (
                            (g.position[0].floor() as i32) >> 4,
                            (g.position[2].floor() as i32) >> 4,
                        );
                        Some((g.conn, regions.of_chunk(chunk)?))
                    })
                    .collect()
            })
            .unwrap_or_default();
        // Wait for any in-flight server-thread async player autosave before lending players out
        // to worker regions so an older snapshot can never overwrite a newer region save.
        let _ = self.finish_player_autosaves(true);
        let mut host = self.lan.take().expect("checked above");
        let mut split_guests = host
            .hub
            .split_guests(regions.count, |conn| region_of_conn.get(&conn).copied());
        let mut trackers = host
            .hub
            .lend_trackers(regions.count, |chunk| regions.of_chunk(chunk))
            .into_iter();
        laps.lap("guests");
        let split = self.split_level(&regions, false);
        laps.lap("split_level");
        let shared = Arc::new(SetShared::default());
        shared.set_forced(&self.streaming.forced);
        // A command on a place of this level runs in the region that owns it (region_scatter.rs).
        self.regions
            .tasks
            .set_level_map(dim, Some(Arc::clone(&shared)));
        let mut set = ResidentSet {
            games: Vec::with_capacity(regions.count),
            lent: Default::default(),
            shared: Arc::clone(&shared),
        };
        let mut lent: FxHashSet<(i32, i32)> = FxHashSet::default();
        for (k, ((part, mut w), (chunks, guests))) in split
            .parts
            .into_iter()
            .zip(games)
            .zip(
                split
                    .chunks
                    .into_iter()
                    .zip(split_guests.iter_mut().map(std::mem::take)),
            )
            .enumerate()
        {
            let mob_ids: Vec<u32> = part.mobs.iter().map(|m| m.id).collect();
            self.lend_region(&mut w, part);
            laps.lap("lend_region");
            // The level's own settings: a game made for another dimension earlier is this one's now.
            w.copy_world_settings_from(self);
            w.regions.saves.inherit_from(&self.regions.saves, false);
            w.refill_entity_ids(&pool);
            self.lend_maps(&mut w);
            self.lend_level_owned(&mut w, &|c| regions.of_chunk(c) == Some(k));
            laps.lap("settings");
            let conns: Vec<u32> = guests.iter().map(|g| g.conn).collect();
            host.hub.away.extend(conns.iter().copied());
            let mut shell = w.lan.take().unwrap_or_else(|| host.region_shell());
            host.lend_region(&mut shell, &conns, &mob_ids, dim, guests);
            if let Some(tracker) = trackers.next() {
                shell.hub.set_tracker(tracker);
            }
            w.lan = Some(shell);
            w.bind_lan_residents();
            self.lend_server_trips(&mut w, &conns);
            self.lend_guest_combat(&mut w, &conns);
            laps.lap("hub");
            // The region claims its sections in the level's map: from here on it owns them.
            let id = self.regions.ids.fetch_add(1, Ordering::Relaxed) + 1;
            let area = regions.area_of(k);
            for (&section, &kind) in &area {
                shared.map.claim(id, section, kind);
            }
            w.regions.area = area;
            w.regions.topology_seen = None;
            w.regions.link = Some(RegionLink {
                shared: Arc::clone(&shared),
                id,
                spares: Arc::clone(&self.regions.spares),
                ids: Arc::clone(&self.regions.ids),
                pool: Arc::clone(&pool),
            });
            if let Some(link) = w.regions.link.clone() {
                w.own_region_streaming(&link);
            }
            self.region_born(&mut w, id);
            for (_, parcel) in self
                .take_arrivals_by(|d, c| (d == dim && regions.of_chunk(c) == Some(k)).then_some(()))
            {
                w.give_arrivals(parcel);
            }
            lent.extend(chunks.iter().map(|c| (c.x, c.z)));
            let mut slot = Slot::new(w, id);
            slot.conns = conns;
            slot.fresh = true;
            set.games.push(slot);
            laps.lap("claim");
        }
        set.lent = Arc::new(lent);
        laps.finish();
        self.lan = Some(host);
        self.regions.prof.note_resident();
        self.regions.prof.add(Step::Split, entered);
        if let Some(set) = self.resident_turn(set, true) {
            self.regions.resident.insert(dim, set);
        }
        Ok(())
    }

    /// The server's turn with the resident regions `set` of the level in place, once a server tick: what their
    /// ticks reported, the watchdog, merges, players handed between them, what is for each region's next tick, and
    /// the server's settings for each region between two ticks.
    /// Each region then goes on with its own schedule on its own thread: nothing here starts a region's tick or
    /// waits for one. `None` once they are back (the tick ran by landing them).
    pub(super) fn resident_turn(
        &mut self,
        mut set: ResidentSet,
        first: bool,
    ) -> Option<ResidentSet> {
        // What their ticks found since the last turn, and the regions that failed or hang, each let go alone.
        for slot in &mut set.games {
            slot.look();
        }
        self.watch_regions(&mut set);
        set.take_in_born();
        if !first {
            if set.games.is_empty() {
                // The watchdog let the last region go.
                self.land_resident_set(set);
                return None;
            }
            self.route_region_chat(Some(&mut set));
            // Players handed off to this level's regions, and those that arrived in it (a command, a portal):
            // each goes to the region that owns where they stand.
            self.deliver_set_handoffs(&mut set);
            // A connection the server holds a guest for is not away, whatever marked it: its packets are the
            // server's again.
            if let Some(host) = self.lan.as_mut() {
                let owned: FxHashSet<u32> = set
                    .games
                    .iter()
                    .flat_map(|s| s.conns.iter().copied())
                    .collect();
                host.hub.release_unowned_away(&owned);
            }
            self.route_strays(&mut set);
            // Raids and the dragon fight a region gave up go on to the region that owns their ground now.
            self.offer_level_owned(&set.shared);
            // The regions with nothing left in them end where they are.
            let mut k = 0;
            while k < set.games.len() {
                if set.games[k].wants.is_some() && self.end_spent_region(&mut set, k) {
                    continue;
                }
                k += 1;
            }
            if set.games.is_empty() {
                self.land_resident_set(set);
                return None;
            }
            if self.lan.is_none() {
                self.regions.prof.landed_because("no host");
                horizon_client::spans::time("regions_land", || self.land_resident_set(set));
                return None;
            }
            // Regions within the merge radius of each other, both between two ticks: one absorbs the other.
            let merging = std::time::Instant::now();
            if self.merge_regions(&mut set) {
                self.regions.prof.add(Step::Split, merging);
            }
        }
        self.stock_spares();
        // Ground a region gave up is the server's to load again, for a join, a portal trip or a forced chunk there.
        if set.shared.map.take_vacated() {
            self.streaming.lent = None;
            let shared = &set.shared;
            Arc::make_mut(&mut set.lent).retain(|&c| !shared.server_owns(c));
            self.streaming.rescan_generation();
        }
        self.streaming.lent = Some(Arc::clone(&set.lent));
        // The server's own streamer keeps to what no resident region owns; a region's streamer loads, lights and
        // saves its own.
        self.streaming
            .set_own(Some(SetShared::vacant_ground(&set.shared)));
        // The level as its regions read it at the start of their ticks.
        set.shared.set_forced(&self.streaming.forced);
        self.publish_global();
        self.deliver_away_out_home();
        let pool = Arc::clone(
            self.regions
                .entity_pool
                .get_or_insert_with(|| Arc::new(AtomicU32::new(self.next_entity + 1))),
        );
        // The server's own game runs on past its block while the set stays out: it takes a new one from the pool
        // whenever it runs low, as the region games do, so its ids never reach a region game's block.
        if self.regions.entity_id_end == 0 {
            self.regions.entity_id_end = self.next_entity;
        }
        self.refill_entity_ids(&pool);
        let copying = std::time::Instant::now();
        let now = std::time::Instant::now();
        let save = self.save_ask();
        let dim_id = self.dim.id();
        let wake = self
            .lan
            .as_ref()
            .is_some_and(|h| h.hub.has_wake_request(dim_id));
        let mut away_out = std::mem::take(&mut self.regions.away_out);
        // The waiting joins' areas where regions hold the ground: only their streamers may load it.
        let joins = self.join_area_in_regions(&set.shared);
        self.regions.join_ready.retain(|c| joins.contains(c));
        self.regions.join_failed.retain(|c| joins.contains(c));
        for slot in &mut set.games {
            // What is for its next tick, whether or not it is in a tick now: the night skip's wake-up, a save the
            // server ran since, a native mod's packets for its players.
            if wake {
                slot.wake_sent += 1;
                let epoch = slot.wake_sent;
                slot.sleep.1 = 0;
                slot.sleep.2 = 0;
                slot.post(move |w| {
                    if let Some(shell) = w.lan.as_mut() {
                        shell.hub.request_wake(dim_id);
                        shell.hub.wake_epoch = shell.hub.wake_epoch.max(epoch);
                    }
                });
            }
            if save.0 > slot.save_sent {
                slot.save_sent = save.0;
                slot.post(move |w| {
                    if w.regions.saves.needs_ask(save) {
                        w.take_save_ask(save);
                    }
                });
            }
            let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut away_out)
                .into_iter()
                .partition(|(uuid, ..)| slot.players.iter().any(|p| p.uuid == *uuid));
            away_out = rest;
            if !mine.is_empty() {
                slot.post(move |w| w.send_away_out(mine));
            }
            // Its game, if it is between two ticks: the server's settings and its streamer's forced chunks.
            let held = slot.home(Some(now)).unwrap_or(false);
            if !held {
                slot.missed += 1;
                if slot.missed >= MISSED_LOOKS {
                    if !first && self.post_region_settings(slot, &pool) {
                        slot.missed = 0;
                    } else {
                        slot.cell.want();
                    }
                }
                continue;
            }
            if std::mem::take(&mut slot.keep) {
                // Held for a merge at the next turn.
                continue;
            }
            let Some(w) = slot.game.as_deref_mut() else {
                continue;
            };
            // The clock, the weather, the rules and the border are the global tick's: the region reads its
            // snapshot at the start of its own tick (`Game::read_global`). A game just lent is given the
            // tick's other settings (its ticket levels) here.
            if first || std::mem::take(&mut slot.fresh) {
                w.copy_tick_settings_from(self);
            }
            if save.0 > slot.save_sent {
                w.take_save_ask(save);
                slot.save_sent = save.0;
            }
            w.refill_entity_ids(&pool);
            // The chunks kept loaded whatever the distance (`/forceload`, a mod's ticket) in the sections this
            // region owns are its streamer's to keep.
            sync_region_forced(&self.streaming, &set.shared, slot.uid, w);
            hand_portal_tickets(&mut self.tickets, &set.shared, slot.uid, w);
            self.serve_waiting_joins(w, slot.uid, &set.shared, &joins);
            w.copy_distances_from(self);
            if let (Some(shell), Some(host)) = (w.lan.as_mut(), self.lan.as_ref()) {
                shell.hub.copy_region_settings(&host.hub);
            }
            if let Err(e) = slot.release() {
                log::error!("a region of {} could not start: {e}", self.dim.id());
            }
        }
        // A packet for a player no region reported yet waits for the next turn.
        self.regions.away_out.extend(away_out);
        if wake && let Some(host) = self.lan.as_mut() {
            host.hub.take_wake_request(dim_id);
            host.hub.set_away_sleep(dim_id, (0, 0, 0));
        }
        self.regions.prof.add(Step::Copy, copying);
        // The regions a region split off before this turn read it.
        set.take_in_born();
        for slot in set.games.iter_mut().filter(|s| s.fresh && s.game.is_some()) {
            if let Some(w) = slot.game.as_deref_mut() {
                w.copy_tick_settings_from(self);
                if w.regions.saves.needs_ask(save) {
                    w.take_save_ask(save);
                }
                sync_region_forced(&self.streaming, &set.shared, slot.uid, w);
                // What split off with it may be ground a join waits on.
                self.serve_waiting_joins(w, slot.uid, &set.shared, &joins);
            }
            slot.fresh = false;
            slot.save_sent = save.0;
            if let Err(e) = slot.release() {
                log::error!("a region of {} could not start: {e}", self.dim.id());
            }
        }
        self.record_region_health(&set);
        Some(set)
    }

    /// A busy worker can finish just after the server asks it to park, losing almost a whole tick
    /// waiting for the next turn. Send the routine work through its inbox instead. Things that move
    /// between games or need the server to read the region's ground still have to park.
    pub(super) fn post_region_settings(&self, slot: &mut Slot, pool: &Arc<AtomicU32>) -> bool {
        if slot.fresh
            || slot.keep
            || slot.wants.is_some()
            || slot.cell.hangs()
            || !self.streaming.forced.is_empty()
            || !self.tickets.portal_tickets().is_empty()
            || !self.pending_spawns.is_empty()
        {
            return false;
        }
        let Some(settings) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.queued_region_settings())
        else {
            return false;
        };
        let pool = Arc::clone(pool);
        let view = self.settings.render_distance;
        let simulation = self.settings.simulation_distance;
        slot.post(move |w| {
            w.refill_entity_ids(&pool);
            // The server has no forced chunks or joins. Drop any left from its last update.
            w.streaming.forced.clear();
            w.streaming.compact_forced.clear();
            w.regions.join_load.clear();
            w.settings.render_distance = view;
            w.settings.simulation_distance = simulation;
            if let Some(shell) = w.lan.as_mut() {
                settings(&mut shell.hub);
            }
        });
        true
    }

    /// What the waiting joins need of region `uid`, asked while its game `w` is between two ticks: it goes on
    /// with a new player's spawn search where that reached its ground, keeps the ground loading that the search
    /// or a join's area waits on, and reports the area's chunks that are there.
    pub(super) fn serve_waiting_joins(
        &mut self,
        w: &mut Game<'_>,
        uid: u64,
        shared: &SetShared,
        joins: &FxHashSet<(i32, i32)>,
    ) {
        let owned = |c| shared.map.owner_of_chunk(c).is_some_and(|o| o.id == uid);
        w.regions.join_load.clear();
        if self.dim == crate::game::Dim::Overworld {
            // A search the server's game started: it reads the finder's columns wherever they are, so each game
            // takes it as far as its own ground goes.
            for p in &mut self.pending_spawns {
                if p.5.is_some() || p.1.is_none() {
                    continue;
                }
                match w.server_player_spawn(p.3, &mut p.1) {
                    Ok(feet) => p.5 = Some(feet),
                    Err(SpawnWait::Loading(c)) if owned(c) => w.regions.join_load.push(c),
                    Err(SpawnWait::Failed(c)) if owned(c) => {
                        w.regions.join_load.push(c);
                        self.regions.join_failed.insert(c);
                    }
                    Err(_) => {}
                }
            }
        }
        for &c in joins {
            if owned(c) {
                w.regions.join_load.push(c);
                if w.streaming.never_ready(&w.world, c.0, c.1) {
                    self.regions.join_ready.remove(&c);
                    self.regions.join_failed.insert(c);
                } else if w.world.chunks.get(&c).is_some_and(|chunk| chunk.lit) {
                    self.regions.join_ready.insert(c);
                    self.regions.join_failed.remove(&c);
                }
            }
        }
    }

    /// The chunks of the Overworld joins' 7x7 areas (`spawn_area_to_load`) that `shared`'s regions own.
    pub(super) fn join_area_in_regions(&self, shared: &SetShared) -> FxHashSet<(i32, i32)> {
        if self.dim != crate::game::Dim::Overworld {
            return FxHashSet::default();
        }
        self.pending_spawns
            .iter()
            .filter_map(|p| p.5)
            .flat_map(crate::game::initial_spawn::spawn_area)
            .filter(|&c| !shared.server_owns(c))
            .collect()
    }

    /// `/tps`' regions and the night skip's sleep counts, from what the regions last reported.
    pub(super) fn record_region_health(&mut self, set: &ResidentSet) {
        let rate = self.clock.rate();
        crate::game::health::record_regions(
            self.dim.id(),
            set.games
                .iter()
                .map(|s| {
                    let (tps, _, ms, late) = s.cell.health(rate);
                    crate::game::health::RegionStat {
                        level: self.dim.id().to_owned(),
                        at: s.places.first().map_or((0, 0), |c| (c.0 << 4, c.1 << 4)),
                        chunks: s.chunks,
                        players: s.places.len(),
                        ms,
                        late,
                        tps,
                    }
                })
                .collect(),
        );
        let (mut a, mut s, mut d) = (0, 0, 0);
        for slot in &set.games {
            a += slot.sleep.0;
            s += slot.sleep.1;
            d += slot.sleep.2;
        }
        if let Some(host) = self.lan.as_mut() {
            host.hub.set_away_sleep(self.dim.id(), (a, s, d));
        }
    }

    /// The watchdog: a region whose last tick failed, or whose tick has run past the limit, is let go alone
    /// ([`Game::let_region_go`]); one past five seconds is told of every five seconds.
    pub(super) fn watch_regions(&mut self, set: &mut ResidentSet) {
        self.regions.last_writes_by = None;
        let mut k = 0;
        while k < set.games.len() {
            if set.games[k].game.is_some() {
                k += 1;
                continue;
            }
            match set.games[k].cell.watch() {
                Watch::Fine(late_ms) => {
                    let slot = &mut set.games[k];
                    if let Some(ms) = late_ms
                        && ms >= 5000.0
                        && slot
                            .told
                            .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(5))
                    {
                        slot.told = Some(std::time::Instant::now());
                        let at = slot.places.first().copied().unwrap_or_default();
                        log::warn!(
                            "region {} near chunk {},{} has ticked for {:.1} s ({} players)",
                            slot.uid,
                            at.0,
                            at.1,
                            ms / 1000.0,
                            slot.places.len()
                        );
                    }
                    k += 1;
                }
                Watch::Failed(e, game) => {
                    self.let_region_go(set, k, game, &format!("its tick failed ({e})"));
                }
                Watch::Hung(t) => {
                    let why = format!("its tick has run for {:.1} s", t.as_secs_f32());
                    self.let_region_go(set, k, None, &why);
                }
            }
        }
    }

    /// A spare or abandoned game no longer reads its world's layout. Both the simulation
    /// and its packet encoder's hub would otherwise keep the old snapshot alive.
    pub(super) fn release_region_layout(&mut self) {
        self.level_shapes = horizon_client::chunk::LevelShapes::VANILLA;
        if let Some(host) = self.lan.as_mut() {
            host.hub.config.levels = horizon_client::chunk::LevelShapes::VANILLA;
        }
    }

    /// Region `k` of `set`, let go by the watchdog, alone: its players are disconnected (not saved: their files
    /// are as the last save left them) and the others told they left; its sections are freed, so its chunks and
    /// entities are read again from disk by whichever game needs them next. `game` is its game as its failed tick
    /// left it, or `None` while its thread still holds it (a hang): nothing of it is ever saved, and it is never
    /// used again. The other regions tick on.
    pub(in crate::game) fn let_region_go(
        &mut self,
        set: &mut ResidentSet,
        k: usize,
        game: Option<Box<Game<'static>>>,
        why: &str,
    ) {
        let mut slot = set.games.remove(k);
        slot.look();
        // The regions it split off before it failed are whole: they stay, with their players.
        for b in std::mem::take(&mut slot.born) {
            let mut born = Slot::new(b.game, b.id);
            born.conns = b.conns;
            born.fresh = true;
            set.games.push(born);
        }
        slot.cell
            .abandoned
            .store(true, std::sync::atomic::Ordering::Release);
        slot.cell.retire();
        let uid = slot.uid;
        let now = std::time::Instant::now();
        let by = *(self.regions.last_writes_by).get_or_insert(now + LAST_WRITES);
        if !(self.save).wait_for_saves_together(by.saturating_duration_since(now)) {
            // Whoever reads what it queued gets it from the queue.
            log::warn!(
                "regions: region {uid}'s last writes are not on the disk yet: they are still queued"
            );
        }
        let reason = horizon_protocol::text::translatable("multiplayer.disconnect.generic", &[]);
        let mut gone = Vec::new();
        if let Some(mut w) = game.or_else(|| slot.game.take()) {
            // Its maps are the server's to save (the shared table holds what its players made):
            // bring its ids home before it is forgotten, as a normal landing does
            // (`take_region_back`), or the next map made reuses one of theirs.
            self.take_maps_back(&mut w);
            // What can still be saved of it is: its waiting pearls go back to the game that
            // owns their chunk, before the game is forgotten below.
            self.take_waiting_pearls_back(&mut w);
            // Rescue held/waiting crossing parcels back to the server game so entities handed
            // over by another region (never written to disk yet) aren't dropped with the dead
            // game.
            let dim = w.dim;
            for mut parcel in w.regions.crossing.drain_parcels() {
                if parcel.dim.is_none() {
                    parcel.dim = Some(dim);
                }
                self.regions.crossing.waiting.push(parcel);
            }
            for (_, parcel) in w.take_arrivals_by(|_, _| Some(())) {
                self.give_arrivals(parcel);
            }
            if let Some(shell) = w.lan.as_mut() {
                gone.extend(shell.hub.guests.iter().map(|g| g.conn));
                shell.hub.drop_all_unsaved(&reason);
            }
            w.release_region_layout();
            // It may hold anything half done: it is not dropped (a drop may write), only forgotten.
            std::mem::forget(w);
        }
        // Whoever its hub could not drop: all of them when its thread still holds it.
        if let Some(host) = self.lan.as_mut() {
            gone.extend((host.hub).drop_away_players(&slot.cell.abandoned, &reason));
        }
        let kicked = gone.len();
        // Their connections' events are the server's again: it holds no player for them, so they go nowhere.
        // Who left it for another game since its last report is that game's.
        let mut conns = std::mem::take(&mut slot.conns);
        conns.extend(gone);
        if let Some(host) = self.lan.as_mut() {
            conns.retain(|&c| !host.hub.lan.shared.roster_has(c));
            host.hub.release_away_conns(&conns);
        }
        for &c in &conns {
            self.forget_away_conn(c);
        }
        // One it split off in the tick that failed or hangs never comes: it goes with it.
        let mut lost = self.regions.tasks.born_of(uid);
        lost.retain(|id| set.games.iter().all(|other| other.uid != *id));
        lost.push(uid);
        // Its chunks are nobody's: the server's streamer, or the region that grows over them, reads them from
        // disk.
        self.streaming.lent = None;
        let shared = Arc::clone(&set.shared);
        Arc::make_mut(&mut set.lent)
            .retain(|&c| (shared.map.owner_of_chunk(c)).is_none_or(|o| !lost.contains(&o.id)));
        self.streaming.lent = Some(Arc::clone(&set.lent));
        for &id in &lost {
            // First the queues, then the ground: whoever finds no owner there any more gets behind what waited for it.
            self.regions
                .tasks
                .merge_region(id, crate::game::region_tasks::SERVER);
            set.shared.map.release_all(id);
            // Nothing can be queued for it now: the portal arrivals its game still holds are this game's.
            self.take_over_arrivals(id);
            // The raids and the End's fight it held go on in the server's game, and in the region that owns their
            // ground when one does.
            self.recover_level_owned(id);
        }
        self.tickets
            .give_portal_tickets(std::mem::take(&mut slot.portal));
        // Hung path: its game is still on its thread and nothing of it could be taken back above, but
        // the shared map-id counter it advanced is the server's: the saved last id follows it, so the
        // next map made (here or after a restart) does not collide with one its players made.
        self.sync_map_ids();
        log::error!(
            "regions: region {uid} of {} was let go: {why}; its {kicked} players were disconnected and its \
             chunks will be read again from disk; the other regions tick on",
            self.dim.id()
        );
        drop(slot);
    }

    /// Region `k`'s own thread found nothing left in it ([`region_is_spent`]): it ends where it is. Its sections are
    /// nobody's, the tasks queued for it are the server's, and its game goes back to the spares. False while it is
    /// in its tick, or when someone came to it since (a join, a hand-off): it lives on.
    pub(super) fn end_spent_region(&mut self, set: &mut ResidentSet, k: usize) -> bool {
        if !set.games[k].at_rest() {
            return false;
        }
        let slot = &mut set.games[k];
        if !slot.born.is_empty() || slot.game.as_deref().is_none_or(|w| !region_is_spent(w)) {
            slot.wants = None;
            return false;
        }
        let mut slot = set.games.remove(k);
        let uid = slot.uid;
        let game = slot.game.take();
        self.streaming.lent = None;
        let shared = Arc::clone(&set.shared);
        Arc::make_mut(&mut set.lent)
            .retain(|&c| shared.map.owner_of_chunk(c).is_none_or(|o| o.id != uid));
        self.streaming.lent = Some(Arc::clone(&set.lent));
        // First the queues, as in `let_region_go`.
        self.regions
            .tasks
            .merge_region(uid, crate::game::region_tasks::SERVER);
        set.shared.map.release_all(uid);
        if let Some(host) = self.lan.as_mut() {
            host.hub.release_away_conns(&slot.conns);
            host.hub
                .take_away_sleep(self.dim.id(), std::mem::take(&mut slot.sleep));
        }
        if let Some(mut w) = game {
            // The raids and the End's fight it still holds (its players left, and its ground unloaded) are the
            // server's game's again: a spare keeps nothing of the level.
            // What its commands still owe an answer for: a player asked, then left.
            self.take_pending_answers(&mut w);
            self.take_raids_back(&mut w);
            self.take_level_owned_back(&mut w);
            self.take_maps_back(&mut w);
            self.take_portal_tickets_back(&mut w);
            // Its waiting pearls are its host shell's, not the level's: they go back to the game
            // that owns their chunk (here, this one) before the shell rides into the spares.
            self.take_waiting_pearls_back(&mut w);
            // Defence in depth: absorb any remaining portal arrivals, trips and crossing/save
            // state before recycling the game.
            for (_, parcel) in w.take_arrivals_by(|_, _| Some(())) {
                self.give_arrivals(parcel);
            }
            self.server_trips.append(&mut w.server_trips);
            self.regions.crossing.absorb(&mut w.regions.crossing);
            self.arrivals_region_home(w.regions.saves.saved);
            self.regions.saves.absorb(&mut w.regions.saves, false);
            self.adopt_parcels_for_landing();
            self.regions.spares.give(w);
        }
        self.regions.prof.ended_empty();
        log::info!(
            "regions: region {uid} of {} ended: nobody and nothing is left in it",
            self.dim.id()
        );
        true
    }

    /// The resident regions of the level in place back: their parts of the level and their players.
    pub(super) fn land_resident_set(&mut self, mut set: ResidentSet) {
        // The level's ground is the server's game's again.
        self.regions.tasks.forget_level_map(&set.shared);
        self.route_region_chat(Some(&mut set));
        self.streaming.lent = None;
        self.regions.join_ready.clear();
        self.regions.join_failed.clear();
        // Everything is home: the server's streamer owns the level again, once the regions' chunks are in.
        self.streaming.set_own(None);
        // One still ticking is waited for (the watchdog's limit at most: one that hangs or failed is let go alone),
        // and the regions it split off are among the set.
        self.regions.last_writes_by = None;
        let until = std::time::Instant::now() + crate::game::region_cell::hang_limit();
        let mut k = 0;
        while k < set.games.len() {
            match set.games[k].home(Some(until)) {
                Ok(true) => k += 1,
                Ok(false) => {
                    self.let_region_go(&mut set, k, None, "it did not end its tick to come home")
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
        set.take_in_born();
        self.take_in_level_owned();
        let mut back = Vec::with_capacity(set.games.len());
        // Whose packets were held for this set's regions: only theirs are released below. Another level's resident
        // regions keep theirs away.
        let mut conns: Vec<u32> = Vec::new();
        for mut slot in set.games {
            conns.extend(slot.conns.iter().copied());
            // The region is home for good: what was queued for it is the server's game's now.
            self.regions
                .tasks
                .merge_region(slot.uid, crate::game::region_tasks::SERVER);
            let Some(mut w) = slot.game.take() else {
                continue;
            };
            let chunks = chunks_of(&w);
            self.take_region_back(&mut w, &chunks);
            if let (Some(host), Some(shell)) = (self.lan.as_mut(), w.lan.as_mut()) {
                host.hub.park_tracker(&mut shell.hub);
                host.take_region_back(shell);
            }
            if let Some(host) = self.lan.as_mut() {
                host.hub
                    .take_away_sleep(self.dim.id(), std::mem::take(&mut slot.sleep));
            }
            back.push(w);
        }
        if let Some(host) = self.lan.as_mut() {
            // Not `release_away`: it frees every away connection, those of another level's resident regions too,
            // whose players' packets (their commands among them) then found no guest at the next poll and were
            // dropped.
            host.hub.release_away_conns(&conns);
            host.hub.restore_guest_order();
        }
        self.adopt_parcels_for_landing();
        self.bind_lan_residents();
        for w in back {
            self.regions.spares.give(w);
        }
        self.deliver_away_out_home();
        self.wake_returned_guests();
        // The regions of this level are home: /tps has no last ticks of them to show.
        crate::game::health::record_regions(self.dim.id(), Vec::new());
    }
}
