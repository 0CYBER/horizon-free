// Included in dedicated/mod.rs to preserve its existing module scope.

/// `MinecraftServer.isAutoSave`: all of Horizon's server levels share this save flag.
fn auto_save(state: &ServerState) -> bool {
    state.lists.lock().unwrap().autosave
}

/// How long after the last player left (or the start, with nobody on) the server gives its memory
/// back: once the chunks around the players are unloaded, then again once the slower ones (saved
/// last, or kept a while by a ticket) are gone. Horizon's own: vanilla's JVM keeps its heap.
const GIVE_BACK_AFTER: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(30)];

/// How often a server with players on has every thread give back the memory its heap holds
/// free. mimalloc returns a page freed from another thread only when its owner collects: the
/// chunks the server unloads were made on the workers and dropped on the server thread, and
/// without this a server that was never empty kept their pages until a restart. Horizon's own.
const RELEASE_WHILE_BUSY: Duration = Duration::from_secs(300);

/// The passes of [`GIVE_BACK_AFTER`] due at `now` and not yet run: nobody on since `empty_since`
/// (None while someone is), `given_back` passes run since.
fn give_back_due(empty_since: Option<Instant>, given_back: usize, now: Instant) -> bool {
    empty_since.is_some_and(|since| {
        GIVE_BACK_AFTER
            .get(given_back)
            .is_some_and(|after| now.duration_since(since) >= *after)
    })
}

/// Whether a pass of [`GIVE_BACK_AFTER`] is due at `now`. While the server is `busy` (a player on,
/// or a `/pregen` task, paused or not, whose chunks still ask for the structure starts the last
/// pass drops) none is, and the wait starts over.
fn empty_pass_due(
    empty_since: &mut Option<Instant>,
    given_back: &mut usize,
    busy: bool,
    now: Instant,
) -> bool {
    if busy {
        *empty_since = None;
        *given_back = 0;
        return false;
    }
    give_back_due(Some(*empty_since.get_or_insert(now)), *given_back, now)
}

/// `MinecraftServer.tickServer`'s pause-when-empty count. `pause_after` is its
/// `pauseWhenEmptySeconds() * 20`; while that is above 0, a tick with no player and no
/// `/tick sprint` running (`ServerTickRateManager.isSprinting`) adds one to `empty_ticks`, and any
/// other tick sets it back to 0. A `/pregen` task keeps the server busy as a player would: paused,
/// nothing would post-process its chunks. Returns whether the server is paused this tick.
fn count_empty_tick(
    empty_ticks: &mut i32,
    pause_after: i32,
    players: usize,
    pregen: bool,
    sprinting: bool,
) -> bool {
    if pause_after > 0 {
        if players == 0 && !pregen && !sprinting {
            *empty_ticks += 1;
        } else {
            *empty_ticks = 0;
        }
    }
    pause_after > 0 && *empty_ticks >= pause_after
}

/// Streaming radius for a level ticked by a server: an empty dedicated server
/// keeps no chunks around spawn (vanilla has no spawn ticket), while an
/// integrated server and a populated dedicated server follow `render_distance`.
fn streaming_radius(dedicated: bool, has_guest: bool, render_distance: i32) -> i32 {
    if dedicated && !has_guest {
        -1
    } else {
        render_distance
    }
}

impl Game<'_> {
    /// Load the spawn area and find the world spawn as single player does,
    /// without keeping a player there. A dedicated server only finds the world
    /// spawn (MinecraftServer.setInitialSpawn): a player's spawn is found as
    /// one joins. However long the terrain takes, as vanilla waits; a stop ends the wait. In
    /// single player that is the player quitting or a crash saving the world, on a dedicated
    /// server a stop signal, which leaves `level.spawn` unset.
    pub(super) fn settle_spawn(&mut self) -> Result<()> {
        let mut told = Instant::now();
        let mut still_loading = || {
            if told.elapsed() >= Duration::from_secs(60) {
                told = Instant::now();
                log::warn!("Horizon: the spawn area is still loading");
            }
        };
        if self.is_dedicated_server() {
            if self.level.spawn.is_none() {
                // `setInitialSpawn`'s `PREPARE_GLOBAL_SPAWN` start, as
                // `LoggingLevelLoadListener` logs it (a dedicated server has
                // no load view to hear the stage).
                log("INFO", "Selecting global world spawn...");
                let [x, y, z] = loop {
                    if self.stopped_by_a_crash() {
                        return Err("a worker panicked while the world was loading".into());
                    }
                    // The tick loop, which takes a stop signal otherwise (`stop_now`), hasn't begun.
                    if horizon_threads::stop_requests() > 0 {
                        // Neither the save nor the exit waits for terrain that may never finish.
                        self.streaming.abandon_generation();
                        return Ok(());
                    }
                    self.update_world();
                    if let Some(pos) = self.find_world_spawn()? {
                        break pos;
                    }
                    self.update_world();
                    still_loading();
                    std::thread::sleep(Duration::from_millis(2));
                };
                self.level.spawn = Some([f64::from(x), f64::from(y), f64::from(z)]);
                self.level.world_spawn.get_or_insert([x, y, z]);
                // setInitialSpawn's bonus chest, by the spawn just found, from the
                // world's saved `bonus_chest`. Its chunk loads first (getChunk(FULL)),
                // and so does the 3x3 around it: a side torch's support can lie in a
                // neighbouring chunk, and a data-pack replacement for the
                // `bonus_chest` feature — placed through the live sim, which drops
                // writes to unloaded chunks — can reach a diagonal one, where
                // vanilla's level loads the chunk on read/write.
                let bonus_chest = self
                    .level
                    .world_gen(&self.world_root)
                    .is_some_and(|g| g.bonus_chest);
                if !self.spawn_hook_cancelled && bonus_chest {
                    for dx in -1..=1 {
                        for dz in -1..=1 {
                            let key = ((x >> 4) + dx, (z >> 4) + dz);
                            self.streaming.load_full_chunk(&mut self.world, key);
                        }
                    }
                    self.place_bonus_chest([x, y, z])?;
                }
                self.streaming.extra.clear();
            }
            self.spawn = self
                .level
                .spawn
                .map(|s| horizon_core::geometry::Vec3::new(s[0] + 0.5, s[1], s[2] + 0.5));
            return Ok(());
        }
        while self.player.is_none() && !self.integrated_stop_requested() {
            match self.spawn_player() {
                // The server runs all the same: each join looks at its own place, and is told.
                Err(error) if error.is::<super::initial_spawn::SpawnChunkFailed>() => {
                    log::error!("{error}");
                    self.level.position = None;
                    break;
                }
                result => result?,
            }
            if self.player.is_some() {
                break;
            }
            self.update_world();
            still_loading();
            std::thread::sleep(Duration::from_millis(2));
        }
        self.player = None;
        Ok(())
    }

    /// Once nobody is on for a while ([`GIVE_BACK_AFTER`]), drop what was kept only to send chunks
    /// again and have every thread give back to the OS the memory its heap holds free, so an empty
    /// server sits near what it took at the start rather than at its busiest.
    /// The last pass also drops the structure starts the generators keep: nobody is near them,
    /// and the starts of every chunk players had visited since the start stayed otherwise.
    /// While players are on or a `/pregen` task is left, the threads give back what their heaps
    /// hold free every [`RELEASE_WHILE_BUSY`].
    fn give_memory_back_when_empty(
        &mut self,
        state: &mut ServerState,
        players: usize,
        now: Instant,
    ) {
        let busy = players > 0 || self.pregen_level().is_some();
        if !empty_pass_due(&mut state.empty_since, &mut state.given_back, busy, now) {
            if busy && now.duration_since(state.released_at) >= RELEASE_WHILE_BUSY {
                state.released_at = now;
                horizon_threads::release_everywhere();
            }
            return;
        }
        state.given_back += 1;
        state.released_at = now;
        if let Some(host) = &self.lan {
            host.hub.encoder.forget_cache();
        }
        if state.given_back == GIVE_BACK_AFTER.len() {
            // A crowd that spread out can leave large per-chunk tables behind
            // without ever changing the view distance. Block contact scratch
            // also keeps two section maps sized for every ticking chunk.
            if !self.streaming.has_parked_work(&self.world) && !self.streaming.busy() {
                // Mobs that despawned before unload can still have their
                // saved UUID and original NBT until the next autosave.
                self.prune_entity_memory();
                self.shrink_level_tables();
                self.tick_scratch = Default::default();
            }
            // Unloading can still write regions after the first pass. Their open files
            // keep the headers in memory even after the last column goes.
            for save in self.level_saves() {
                save.close_idle_regions();
            }
            // The tracker reuses each entity's metadata and equipment from tick to tick.
            // After the last guest leaves, even a small crowd can leave megabytes behind.
            if let Some(host) = &mut self.lan {
                host.states.shrink_to_fit();
            }
            self.streaming.forget_kept_starts();
            for streaming in self.levels.parked_streamings() {
                streaming.forget_kept_starts();
            }
        }
        horizon_client::lan::conn::forget_shared_frames();
        horizon_threads::release_everywhere();
    }

    /// Where the level's players are now, for the size of its ticket map. A region knows its own
    /// players; the server's game also knows who left the level, from it or from a region, and
    /// counts everybody's moves, once a tick.
    fn move_ticket_players(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let elsewhere = |conn: u32| {
            let sets = self.regions.resident.iter();
            sets.filter(|(dim, _)| **dim != self.dim)
                .flat_map(|(_, set)| set.games.iter())
                .any(|slot| slot.players.iter().any(|p| p.conn == conn))
        };
        // One who disconnects in a region stays `away`, and only the shared roster drops them.
        let left = |conn| !host.hub.lan.shared.roster_has(conn);
        let gone = |conn| !host.hub.away.contains(&conn) || left(conn) || elsewhere(conn);
        let here = host.loading_players(self.dim.id(), self.spectators_generate_chunks());
        if self.regions.link.is_some() {
            self.streaming.move_players(here);
        } else {
            self.streaming.count_moves(here, gone);
        }
    }

    pub(super) fn spectators_generate_chunks(&self) -> bool {
        self.ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPECTATORS_GENERATE_CHUNKS)
    }

    /// The first loading guest chunk in the level in place, if any.
    fn loading_guest_chunk(&self) -> Option<(i32, i32)> {
        let rule = self.spectators_generate_chunks();
        self.lan.as_ref().and_then(|h| {
            // A held player (arriving from another server) is sent the level too, so it
            // holds the world loaded around it as a placed player does.
            h.loading_chunks(rule).next()
        })
    }

    /// Streaming radius for the level in place on a dedicated server: `-1` while
    /// nobody is loading chunks in this level, `settings.render_distance` once someone is.
    pub(super) fn dedicated_streaming_radius(&self) -> i32 {
        streaming_radius(
            self.is_dedicated_server(),
            self.loading_guest_chunk().is_some(),
            self.settings.render_distance,
        )
    }

    /// The chunks to keep loaded: the players' (lan_update_streaming). While
    /// nobody is online a dedicated server keeps none (vanilla has no spawn
    /// ticket), an integrated one the spawn chunk's.
    pub(super) fn update_dedicated_streaming(&mut self) {
        self.move_ticket_players();
        self.update_streaming_area();
    }

    /// [`Self::update_dedicated_streaming`] for a view pass, which comes after the level's turn:
    /// `players_left_levels` has counted its players. Who came since waits for the next turn.
    pub(super) fn update_viewed_streaming(&mut self) {
        if self.level_has_players(self.dim)
            && let Some(host) = self.lan.as_ref()
        {
            let here = host.loading_players(self.dim.id(), self.spectators_generate_chunks());
            self.streaming.move_players(here);
        }
        self.update_streaming_area();
    }

    fn update_streaming_area(&mut self) {
        let guest = self.loading_guest_chunk();
        self.streaming.radius = streaming_radius(
            self.is_dedicated_server(),
            guest.is_some(),
            self.settings.render_distance,
        );
        let spawn = self
            .spawn
            .map(|s| ((s.x.floor() as i32) >> 4, (s.z.floor() as i32) >> 4));
        if let Some(c) = guest.or(spawn) {
            self.streaming.center = c;
        }
    }
}
