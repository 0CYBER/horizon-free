impl Game<'_> {
    /// One server tick (`MinecraftServer.tickServer`): each level with
    /// players or forced chunks in turn (`tickChildren`), its chunks streamed
    /// and loaded and its world ticked. The first pass reads the network and runs the
    /// tick's shared parts (the clock, the weather, functions, the autosave);
    /// the next ones only their level. While `paused`, the connections and
    /// chunk streaming still run. The native server tick hook brackets it
    /// (`ServerTickStart` before the first level, `ServerTickEnd` after the last).
    pub(super) fn tick_server(&mut self, paused: bool) -> Result<()> {
        self.with_residency_tick(|game| game.tick_server_body(paused))
    }

    /// `tick`, one level's entities and blocks, with what mods' blocks hear of the entities on them
    /// (`Block.stepOn`, `fallOn`, a minecart's pass): told as it happens on a `server`, and the writes they ask
    /// for made once `tick` is done. The server's own levels and every region's tick run in it.
    pub(super) fn with_block_contacts<R>(
        &mut self,
        server: bool,
        tick: impl FnOnce(&mut Self) -> R,
    ) -> R {
        // A tick that panicked on this thread (a region's, on a worker that goes on) leaves its contacts behind.
        horizon_client::block_contact::truncate_pending(0);
        let level = server.then_some(self.dim.id());
        let result = horizon_client::block_contact::in_level(level, || tick(self));
        // A region let go during its tick writes no more.
        if self.region_abandoned() {
            horizon_client::block_contact::truncate_pending(0);
        }
        self.drain_entity_inside();
        result
    }

    fn tick_server_body(&mut self, paused: bool) -> Result<()> {
        self.begin_game_tick();
        // `tickRateManager.tick()` once per server tick, before any level
        // (each `ServerLevel.tick` only reads `runsNormally`), and the native
        // `ServerTickStart` before that level work (NeoForge's
        // `ServerTickEvent.Pre`). A paused pass and a held server tick nothing.
        let running = if !paused && !self.agent.hold_server {
            self.clock.check_sprint_completion();
            if let Some(report) = self.clock.take_sprint_report() {
                // ServerTickRateManager.finishTickSprint: the server's sendSuccess.
                self.console_broadcast = Some(true);
                self.sprint_report(&report);
                self.console_broadcast = None;
                self.send_admin_feedback(None);
                self.admin_feedback.clear();
                // Then onTickRateChanged, its mods outside the server's broadcast.
                self.on_tick_rate_changed();
            }
            Some(self.clock.tick_world_runs())
        } else {
            None
        };
        let server = self.is_logical_server();
        if server && running.is_some() {
            self.regions.prof.begin();
        }
        if server {
            self.run_requested_saves();
        }
        // What the regions asked of the server thread's own game, and the players they handed off for it.
        if server && running.is_some() {
            self.run_server_tasks();
            self.deliver_server_handoffs();
        }
        // A config edited while the server is paused (empty) still reloads.
        // The parts outside every level get spans of their own, so that a slow
        // tick's line and `horizon-report` say when a mod's tick hook took it.
        if server {
            let _span = horizon_client::spans::guard("mod_configs_poll");
            self.native_configs_poll();
        }
        if let Some(running) = running
            && server
        {
            let _span = horizon_client::spans::guard("mods_server_tick_start");
            self.native_lifecycle_server_tick_start(running);
        }
        let observe_level = running.is_some() && server;
        // Entering another level swaps the level state, not the local player or its seat.
        #[cfg(feature = "state-digest")]
        let local_dim = self.dim;
        let dims = self.levels_to_tick();
        let order = dims.clone();
        let n = dims.len();
        let all: Vec<Dim> = Dim::all().into_iter().collect();
        let mut turns = 0;
        let mut result = Ok(());
        for (k, dim) in dims.into_iter().enumerate() {
            // Each level's share of the tick (the first one also reads the network and runs the
            // tick's shared parts): `horizon-report`'s `level_*` spans.
            horizon_threads::work::set_dim(match dim {
                Dim::Overworld => 1,
                Dim::Nether => 2,
                Dim::End => 3,
                Dim::Extra(_) => 0,
            });
            let _level_span = horizon_client::spans::guard(match dim {
                Dim::Overworld => "level_overworld",
                Dim::Nether => "level_the_nether",
                Dim::End => "level_the_end",
                Dim::Extra(_) => "level_extra",
            });
            let entering = Instant::now();
            if let Err(e) = self.enter_level(dim) {
                result = Err(e);
                break;
            }
            if let Some(turn) = all.iter().position(|&d| d == dim) {
                self.players_left_levels(&all[turns..turn]);
                turns = turn + 1;
            }
            #[cfg(feature = "state-digest")]
            self.begin_state_dispatch(server);
            self.level_pass = Pass {
                first: k == 0,
                last: k + 1 == n,
                running,
                packets_drained: false,
            };
            if observe_level {
                // The native mods' tasks for the entities and chunks of this level that the server's game holds.
                self.run_native_placed_tasks();
            }
            if observe_level && let Some(level) = self.level(dim.id()) {
                self.native_level_tick_pre(level);
            }
            horizon_client::spans::time("dedicated_streaming", || {
                self.update_dedicated_streaming();
            });
            if running == Some(true) {
                self.streaming.purge_unknown_tickets();
            }
            horizon_client::spans::time("update_world", || self.update_world());
            if running == Some(false) {
                // ServerChunkCache clears its lookup cache even when ticket expiry is frozen.
                self.streaming.clear_full_column_cache();
            }
            self.regions
                .prof
                .add(super::region_profile::Step::Stream, entering);
            if dim == Dim::Overworld
                && self.world_spawn_pending
                && let Err(e) = self.find_pending_world_spawn()
            {
                result = Err(e);
                break;
            }
            let tick_span = horizon_client::spans::guard("level_tick");
            result = self.with_block_contacts(server, |game| {
                if paused {
                    game.tick_lan(true);
                    Ok(())
                } else if k == 0 {
                    game.tick()
                } else {
                    let running = running.unwrap_or_else(|| game.clock.world_runs());
                    // ClientLevel.tick: the sky flash fades in a frozen level too.
                    game.tick_weather_effects();
                    game.tick_world(running)
                }
            });
            drop(tick_span);
            if result.is_err() {
                break;
            }
            if observe_level && let Some(level) = self.level(dim.id()) {
                self.native_level_tick_post(level);
            }
            #[cfg(feature = "state-digest")]
            self.state_digest_tick(dim, running, local_dim);
            horizon_client::spans::time("server_debug", || self.publish_server_debug(dim));
            // An entity that crossed into a level that already ticked this
            // server tick is in it when the tick ends (`addDuringTeleport`).
            if running == Some(true) {
                let _span = horizon_client::spans::guard("late_portal_arrivals");
                let mut moved = false;
                for &earlier in &order[..k] {
                    if !self.arrival_chunks(earlier).is_empty() && self.enter_level(earlier).is_ok()
                    {
                        self.land_portal_arrivals();
                        moved = true;
                    }
                }
                if moved && k + 1 < n {
                    self.enter_level(dim)?;
                }
            }
        }
        // The levels left out still tick their border, as every `ServerLevel.tick` does. Before
        // the view passes, which leave the last viewed level in place: every level left out is
        // parked here, and a viewed one is sent its border as it now is.
        if result.is_ok() && running == Some(true) {
            for (dim, parked) in &mut self.levels.parked {
                if !order.contains(dim) {
                    parked.streaming.purge_unknown_tickets();
                }
            }
            let _span = horizon_client::spans::guard("idle_borders");
            result = self.tick_idle_borders(&order);
        }
        self.players_left_levels(&all[turns..]);
        // Finish unloading even if the empty server paused before the workers finished.
        if result.is_ok() {
            result = self.drain_idle_levels(&order);
        }
        // Loaded views and temporary spawn holds stream without ticking the level.
        if result.is_ok() {
            result = self.run_view_passes(&order, running == Some(true));
        }
        if let Some(&first) = order.first()
            && self.dim != first
        {
            let _ = self.enter_level(first);
        }
        self.level_pass = Pass::default();
        if result.is_err() {
            self.native_lifecycle.cancel_server_tick();
        }
        result?;
        // The levels mods asked to open or close: now that no level is in the middle of a tick.
        self.apply_runtime_levels();
        let closed = {
            let _span = horizon_client::spans::guard("close_idle_levels");
            self.close_idle_levels()
        };
        if let Err(error) = closed
            && !error.is::<horizon_client::save::StorageFailed>()
        {
            self.native_lifecycle.cancel_server_tick();
            return Err(error);
        }
        // `ServerTickEnd`: an errored tick or an idle-close failure (at
        // the `?` above) never reaches this site.
        {
            let _span = horizon_client::spans::guard("mods_server_tick_end");
            self.native_lifecycle_server_tick_end(paused);
        }
        self.regions.prof.end();
        Ok(())
    }

    /// Count a failure even when the writer reports it on a later tick. Only a completed
    /// save breaks the streak, so a persistent failure logs once a minute after the first.
    fn log_autosave_failure(&mut self, error: impl std::fmt::Display) {
        self.autosave_failures = self.autosave_failures.saturating_add(1);
        if self.autosave_failures == 1
            || self
                .autosave_failures
                .is_multiple_of(60 * 20 / AUTOSAVE_RETRY_TICKS)
        {
            log::error!(
                "the autosave failed ({} in a row), tried again in {AUTOSAVE_RETRY_TICKS} ticks: {error}",
                self.autosave_failures
            );
        }
    }

    /// `tick_server` as a server thread runs it, timed whenever spans are on.
    pub(super) fn tick_server_timed(&mut self, paused: bool) -> Result<()> {
        self.tick_server_spans(paused, |_| {})
    }

    /// `tick_server_timed`, handing the tick's timing to `record` while spans are on.
    pub(super) fn tick_server_spans(
        &mut self,
        paused: bool,
        record: impl FnOnce(TickTiming),
    ) -> Result<()> {
        let started = Instant::now();
        // The game carried on past any turn a caught panic interrupted before this tick.
        self.lan_interrupted_turns.clear();
        horizon_threads::work::tick_start();
        let result = self.tick_server_recorded(paused, record);
        horizon_threads::work::tick_end(started.elapsed().as_nanos() as u64);
        result
    }

    fn tick_server_recorded(
        &mut self,
        paused: bool,
        record: impl FnOnce(TickTiming),
    ) -> Result<()> {
        if self.options.spikes.is_none() && !horizon_client::spans::recording_here() {
            let result = self.tick_server(paused);
            // An event trace alone still empties the mod timings' pool on its beat.
            super::native_profile_session::tick_end(&[]);
            return result;
        }
        // Discard between-tick work (such as the chunk pump) before timing this tick.
        horizon_client::spans::take_raw();
        let (started, cpu) = (Instant::now(), horizon_client::spans::thread_cpu());
        let result = self.tick_server(paused);
        let wall = started.elapsed().as_secs_f32() * 1000.0;
        let cpu = horizon_client::spans::thread_cpu()
            .zip(cpu)
            .map(|(end, start)| (end - start).as_secs_f32() * 1000.0);
        // Taken every tick: nothing else takes this thread's spans.
        let raw = horizon_client::spans::take_raw();
        // A profiler session sums them, and empties the mod timings' pool when it is due.
        super::native_profile_session::tick_end(&raw);
        // The spans go to the slow ring; whose packets or events took the tick stays in the owner's log.
        let notes = horizon_client::spans::take_notes();
        if let Some(threshold) = self.options.spikes
            && wall > threshold
            && !notes.is_empty()
        {
            log::info!(
                "Horizon: {wall:.1} ms tick was busy with: {}",
                slowest_steps(&notes)
            );
        }
        record(TickTiming {
            wall_ms: wall,
            cpu_ms: cpu,
            raw,
        });
        result
    }

    /// What `Game::tick` runs for a server's first level.
    ///
    /// Only a logical server reaches this: its players are guests, swapped in for
    /// their turns (`as_guest`), and the window's player is a client of it. A
    /// connected client's copies of these shared parts (the clock's client
    /// face, the weather levels, its time) move on the remote path instead.
    pub(super) fn tick_first_level(&mut self) -> Result<()> {
        let began = Instant::now();
        self.ticks += 1;
        self.repro_tick();
        // `/tick freeze` stops the world but not the player.
        let running = match self.level_pass.running {
            Some(running) => running,
            None => self.clock.world_runs(),
        };
        span("mods_inventory_ticks", || self.native_inventory_ticks());
        if running {
            // `MinecraftServer.tickChildren`: `commandFunctions` runs before
            // any level ticks, so a tick function reads the game time and the
            // day clock from before this tick. Vanilla's SavedData is loaded
            // long before this point; the lazy scoreboard/storage read has to
            // be done by then too, or a load tag writes over what it restores.
            self.load_scoreboard();
            // Tick, load and scheduled functions run here, on the server thread's game, with no region
            // brought home: a line that works on the targets its selectors find is also sent to the regions
            // that hold them (docs/hosting.md, "Commands across regions").
            span("tick_functions", || self.tick_functions());
            self.world.game_time += 1;
            // `ClientLevel.tickTime` then `removeBlockBreakingProgress`, same tick.
            self.expire_client_cracks();
            if self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::ADVANCE_WEATHER)
            {
                self.world.weather.tick_timers(&mut self.world.random);
            }
            self.world.weather.tick_levels();
        } else if self.clock.still() {
            // Under `HORIZON_STILL` a frozen world's rain and thunder sit at their levels, as a
            // shader pack's smoothed values do, so `/weather rain` shows full rain without
            // stepping the world (and its mobs) through the fade.
            self.world.weather.settle_levels();
        }
        // ClientLevel.tick: the sky flash fades in a frozen level too.
        self.tick_weather_effects();
        if let Err(error) = span("player_autosaves", || self.finish_player_autosaves(false)) {
            self.log_autosave_failure(error);
        }
        if self.finish_arrivals_save() {
            self.save_portal_arrivals(false);
        }
        // MinecraftServer.tickServer's countdown, then autoSave: three
        // hundred seconds of ticks at the rate the server runs at now.
        self.ticks_until_autosave -= 1;
        self.autosaving = self.ticks_until_autosave <= 0;
        if let Some(serving) = &self.serving {
            serving.set_saving(self.autosaving);
        }
        if self.autosaving {
            // `MinecraftServer.tickServer` runs `autoSave` without letting what it throws end the server: a save
            // that fails is logged and tried again shortly, so a world never goes unsaved for good. A latched
            // storage failure skips the save entirely (the failure is already reported where it latched); the
            // next autosave still runs at the usual interval.
            match span("autosave", || self.save_game_if_storage_healthy(false)) {
                Ok(_) => {
                    self.ticks_until_autosave = self.next_autosave_interval();
                }
                Err(error) => {
                    self.log_autosave_failure(error);
                    self.ticks_until_autosave = AUTOSAVE_RETRY_TICKS as i64;
                }
            }
            if let Some(serving) = &self.serving {
                serving.set_saving(false);
            }
        }
        if running {
            self.advance_clock();
            // `ServerLevel.tickTime`, once the clock has moved on.
            span("scheduled_functions", || self.run_scheduled_functions());
        }
        self.tick_totem();
        self.update_totem_ready();
        span("tick_command_extras", || self.tick_command_extras());
        self.regions
            .prof
            .add(super::region_profile::Step::Prelude, began);
        self.tick_world(running)
    }

    /// The end of `MinecraftServer.runServer`'s loop for a server thread:
    /// the next tick starts one tick length after this one, or straight away
    /// while the sprint runs (`checkShouldSprintThisTick`). A server more
    /// than two seconds behind skips the ticks it missed: that returns how far
    /// behind it was, for the overload warning.
    pub(super) fn wait_for_next_server_tick(
        &mut self,
        next: &mut Instant,
        paused: bool,
    ) -> Option<Duration> {
        if self.is_dedicated_server() {
            horizon_threads::jobs::pool().lend_core(self.nobody_plays_yet());
        }
        let now = Instant::now();
        if !paused && self.clock.sprinting() {
            *next = now;
            return None;
        }
        *next += self.clock.tick_duration();
        if *next > now {
            // The chunks loading (the players', force-loaded ones, a
            // `/pregen` task) keep the workers fed until the next tick.
            self.pump_chunks(*next, paused);
            let now = Instant::now();
            if *next > now {
                std::thread::sleep(*next - now);
            }
        } else if now - *next > Duration::from_secs(2) {
            let behind = now - *next;
            *next = now;
            return Some(behind);
        }
        None
    }

    /// The levels this server tick runs, in `MinecraftServer.levels` order
    /// (the Overworld, the Nether, the End): every level with a player in
    /// it, forced chunks or a `/pregen` task, or the Overworld while idle.
    pub(super) fn levels_to_tick(&self) -> Vec<Dim> {
        let mut dims: Vec<Dim> = Dim::all()
            .into_iter()
            .filter(|&dim| self.needs_level_tick(dim))
            .collect();
        if dims.is_empty() {
            dims.push(Dim::Overworld);
        }
        dims
    }

    /// A single level can acquire a ticket while other levels run. Recheck
    /// just that one without rebuilding the whole tick list before a drain.
    fn needs_level_tick(&self, dim: Dim) -> bool {
        let guests = self
            .lan
            .as_ref()
            .map_or(&[][..], |h| h.hub.guests.as_slice());
        // `/forceload`ed chunks, or a native mod's tickets.
        let forced = if dim == self.dim {
            !self.streaming.forced.is_empty()
        } else {
            self.levels
                .parked
                .get(&dim)
                .is_some_and(|p| !p.streaming.forced.is_empty())
        };
        guests.iter().any(|g| g.dimension == dim.id() && g.participates_in_player_simulation())
            || self.lan.as_ref().is_some_and(|host| {
                host.fake_chunk_loaders(dim.id(), self.spectators_generate_chunks())
                    .next()
                    .is_some()
            })
            || self.level_has_residents(dim)
            // A viewer count not yet told to 0 (`tick_mod_container_viewers`).
            || self.mod_container_viewers.keys().any(|(k, _)| *k == dim.id())
            || self.player_bed_levels().any(|b| b == dim)
            || forced
            // A game test runs in its own level, players or not.
            || self.game_tests.has_tests_in(dim)
            || self.pregen_level() == Some(dim)
            // A pending portal arrival keeps its destination level running so it can land.
            || !self.arrival_chunks(dim).is_empty()
            // A portal or ender pearl ticket keeps its dimension active
            // (`TicketType.shouldKeepDimensionActive`).
            || self.timed_tickets_hold(dim)
            // So does a viewed `Ticking` area (arismoko/horizon#3716), for its chunks only.
            || self.viewed_level(dim) == Some(true)
            // A reset's spawn search runs in the Overworld's turn, whoever else is playing.
            || (self.world_spawn_pending && dim == Dim::Overworld)
            // A new player's waiting spawn search runs there too, until it places them.
            || (!self.pending_spawns.is_empty() && dim == Dim::Overworld)
    }

    /// `ServerLevel.tick`'s `getWorldBorder().tick()` for the parked levels this server tick
    /// leaves out (`levels_to_tick`): `MinecraftServer.tickChildren` ticks every level, players
    /// or not, so a border set to move keeps moving with nobody in its level. Nobody watches
    /// such a level (a player in it has it ticked), so what its players were told is brought
    /// up to date without a packet; whoever enters gets the whole border
    /// (`PlayerList.sendLevelInfo`). A change that ends here fires the finish hook with its
    /// level in place, as it does from the level's own tick (`tick_worldborder`).
    fn tick_idle_borders(&mut self, ticked: &[Dim]) -> Result<()> {
        let mut finished = Vec::new();
        for (dim, p) in &mut self.levels.parked {
            // A static border's tick changes nothing (`StaticBorderExtent.update`).
            if ticked.contains(dim) || p.border.remaining_ticks() <= 0 {
                continue;
            }
            p.border.tick();
            if let Some(sent) = p.border_sent.as_mut() {
                *sent = horizon_client::lan::border::Sent::of(&p.border);
            }
            if p.border.remaining_ticks() == 0 {
                finished.push(*dim);
            }
        }
        if finished.is_empty() || !self.is_logical_server() {
            return Ok(());
        }
        let back = self.dim;
        for dim in finished {
            self.enter_level(dim)?;
            self.native_world_border_bounds_change_finish();
        }
        self.enter_level(back)
    }

    /// Portal and ender pearl tickets keep their level ticking. A pearl's
    /// gateway exit ticket runs down separately in `keep_gateway_destinations`,
    /// even if the pearl itself is gone.
    pub(super) fn timed_tickets_hold(&self, dim: Dim) -> bool {
        if dim == self.dim {
            self.tickets.keeps_dimension_active() || !self.end.travel.tickets.is_empty()
        } else {
            self.levels.parked.get(&dim).is_some_and(|p| {
                p.tickets.keeps_dimension_active() || !p.gateways.tickets.is_empty()
            })
        }
    }

    /// `PrepareSpawnTask.Ready.keepAlive` at the final placement. A held proxy login gets
    /// its ticket only when the transfer commits, at the position it imported.
    pub(in crate::game) fn keep_player_spawn_loaded(&mut self, conn: u32) {
        let rule = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::SPECTATORS_GENERATE_CHUNKS);
        let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) else {
            return;
        };
        if !g.placed || !super::game_mode::loads_chunks(rule, g.spectator()) {
            return;
        }
        let dim = Dim::from_name(g.dimension);
        if dim == self.dim {
            self.tickets.add_player_spawn(g.chunk());
        } else if let Some(level) = self.levels.parked.get_mut(&dim) {
            level.tickets.add_player_spawn(g.chunk());
        }
    }

    pub(super) fn player_spawn_ticket_holds(&self, dim: Dim) -> bool {
        if dim == self.dim {
            !self.tickets.player_spawn_tickets().is_empty()
        } else {
            self.levels
                .parked
                .get(&dim)
                .is_some_and(|p| !p.tickets.player_spawn_tickets().is_empty())
        }
    }

    /// The parked levels that hold a projectile `of` matches.
    pub(super) fn parked_levels_with_projectile(
        &self,
        of: impl Fn(&horizon_client::projectiles::Projectile) -> bool,
    ) -> Vec<Dim> {
        let mut dims: Vec<Dim> = self
            .levels
            .parked
            .iter()
            .filter(|(_, p)| p.projectiles.iter().any(&of))
            .map(|(d, _)| *d)
            .collect();
        dims.sort_by_key(|d| d.id());
        dims
    }

    /// The areas the level in place's portal and ender pearl tickets keep streamed: around each
    /// exit its block-ticking chunks and their neighbours, the ring vanilla
    /// keeps `FULL` (level 33), so the outer block-ticking ring is a ticking
    /// chunk too; and at least the chunks its expiry waits for
    /// (`portal_ticket_can_expire`).
    pub(super) fn portal_ticket_areas(&self) -> Vec<((i32, i32), i32)> {
        let block_ticking = i32::from(horizon_client::ticket_levels::BLOCK_TICKING);
        self.tickets
            .timed_tickets()
            .map(|t| (t.chunk, (block_ticking - t.level).max(1)))
            .collect()
    }

    /// The areas the level in place's `PLAYER_SPAWN` tickets keep loaded: the 7x7 around
    /// the chunk (level 30), as `portal_ticket_areas` reaches for a `PORTAL` ticket's.
    pub(super) fn spawn_ticket_areas(&self) -> Vec<((i32, i32), i32)> {
        let block_ticking = i32::from(horizon_client::ticket_levels::BLOCK_TICKING);
        self.tickets
            .player_spawn_tickets()
            .iter()
            .map(|t| (t.chunk, (block_ticking - t.level).max(1)))
            .collect()
    }
}

/// The steps a slow tick noted as its slowest (`spans::note`), whose packets or which player's event.
fn slowest_steps(notes: &[(f32, String)]) -> String {
    let list: Vec<String> = notes
        .iter()
        .map(|(ms, what)| format!("{what} {ms:.1}"))
        .collect();
    list.join(", ")
}
