use super::super::{health, levels::TickTiming, tick_profile};
use super::{
    Game, OVERLOAD_WARNING_INTERVAL, Result, ServerState, StopReason, StopWatchdog, Watchdog,
    auto_save, count_empty_tick, log, overload_warning, panic_message, report, supervised,
};
use horizon_client::server_perf::TickDetail;
use std::time::{Duration, Instant};

// Only the console/control prelude and simulation are panic boundaries. Keep a caught
// panic distinct from a server error until the watchdog and captures have stopped.
enum TickFailure {
    Panic(String),
    Error(Box<dyn std::error::Error>),
}

type TickResult<T> = std::result::Result<T, TickFailure>;

struct MeasuredTick {
    began: Instant,
    method: Duration,
    detail: Option<TickDetail>,
}

impl Game<'_> {
    pub(super) fn run_dedicated_ticks(
        &mut self,
        state: &mut ServerState,
        function_permission: u8,
        max_tick_time: i64,
    ) -> Result<()> {
        let next = Instant::now();
        self.fns.permission = Some(function_permission);
        let watchdog = Watchdog::start(max_tick_time);
        let _stop_watchdog = StopWatchdog(watchdog.clone());
        let outcome = self.dedicated_tick_loop(state, next, watchdog.as_deref());
        if let Some(watchdog) = &watchdog {
            watchdog
                .running
                .store(false, std::sync::atomic::Ordering::Relaxed);
        }
        // Always despawn any active virtual operator (closing its native menu) on both normal and
        // error/panic exits, without letting a close-hook panic prevent the shutdown save.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.despawn_virtual_operator();
        }));
        self.finish_perf_capture(state, StopReason::Shutdown);
        let done = report::log_saved(&mut state.perf, true);
        self.perf_captures_done(done);
        match outcome {
            Ok(()) => Ok(()),
            Err(TickFailure::Error(err)) => Err(err),
            Err(TickFailure::Panic(message)) => std::panic::resume_unwind(Box::new(message)),
        }
    }

    fn dedicated_tick_loop(
        &mut self,
        state: &mut ServerState,
        mut next: Instant,
        watchdog: Option<&Watchdog>,
    ) -> TickResult<()> {
        let mut overload_warned: Option<Instant> = None;
        // When the watchdog last took its performance-stats snapshot from
        // this loop; the watchdog thread cannot reach a stuck tick for it.
        // The snapshot walks every entity and block entity, so it refreshes
        // every 30 s (the first at once): the watchdog only fires after
        // `max-tick-time` (60 s by default), so a fresher one buys nothing.
        let mut watchdog_stats_at: Option<Instant> = None;
        // `/stop`, or a stop signal (the shutdown hook's `halt`): either way the players and levels are
        // saved below, after the wait `[transfer]` may make (transfer.rs).
        if supervised()
            && let Some(host) = &self.lan
        {
            host.hub.start_restart_window();
        }
        while !self.stop_now(state) {
            self.server_tick_deadline = Some(next + self.clock.tick_duration());
            let tick_start = Instant::now();
            // The parts of the tick outside `tick_server`, as top-level spans of a captured or slow tick
            // (`server_prelude` with `server_console`, `server_after`; `tick_other` is the rest).
            let stretch = horizon_client::server_perf::spans::Stretch::start();
            if let Some(watchdog) = watchdog {
                if watchdog_stats_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(30)) {
                    let (random_tick_rate, level_stats) = self.watchdog_stats();
                    watchdog.set_stats(random_tick_rate, level_stats);
                    watchdog_stats_at = Some(Instant::now());
                }
                watchdog.tick_due(next, self.clock.tick_duration());
            }
            // The console's lines and the control socket run in the tick too
            // (`handleConsoleInputs`): a panic there is the same crash.
            let prelude = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                while let Ok(line) = state.console.try_recv() {
                    self.console_line(state, &line);
                    self.hold_console_scatter(Vec::new(), None);
                }
                self.poll_server_control(state);
            }));
            if let Err(payload) = prelude {
                return Err(TickFailure::Panic(panic_message(payload.as_ref())));
            }
            let console_span = horizon_client::spans::Span {
                depth: 1,
                ..stretch.span("server_console")
            };
            let paused = self
                .update_dedicated_pause(state)
                .map_err(TickFailure::Error)?;
            let prelude_span = stretch.span("server_prelude");
            let mut tick = self.measure_dedicated_tick(state, paused)?;
            let after = horizon_client::server_perf::spans::Stretch::start();
            self.drain_dedicated_tick(state);
            // MinecraftServer.tickServer records each tick's time, for /tick query (and the status).
            let took = tick_start.elapsed();
            self.clock.record(took);
            // logFullTickTime: the tick-time sample goes to the connections
            // subscribed to it, as RemoteSampleLogger.useSample sends it.
            self.emit_dedicated_tick_sample(tick.began, tick.method);
            health::record_tick(took);
            if let Some(host) = self.lan.as_mut() {
                host.hub.anticheat_record_tick_duration(took);
            }
            let whole = stretch.span("tick");
            if let Some(detail) = tick.detail.as_mut() {
                horizon_client::server_perf::spans::complete_tick(
                    detail,
                    whole,
                    &[console_span, prelude_span, after.span("server_after")],
                );
            }
            state.perf.tick(
                state.perf_epoch.elapsed().as_secs_f64(),
                whole.ms,
                tick.detail,
                || self.perf_world_counts(),
                || self.wire_bytes(),
            );
            self.poll_server_memory_snapshot(state);
            state.ticked(Instant::now());
            // MinecraftServer.runServer: a server more than a second's ticks
            // behind skips them and says so, at most every 15 seconds.
            if let Some(behind) = self.wait_for_next_server_tick(&mut next, paused)
                && overload_warned.is_none_or(|at| at.elapsed() >= OVERLOAD_WARNING_INTERVAL)
            {
                overload_warned = Some(Instant::now());
                log(
                    "WARN",
                    &overload_warning(behind, self.clock.tick_duration()),
                );
            }
        }
        Ok(())
    }

    fn update_dedicated_pause(&mut self, state: &mut ServerState) -> Result<bool> {
        // The players a region holds count too: with regions on, the server's own hub can hold nobody.
        let players = self
            .lan
            .as_ref()
            .map_or(0, |h| h.hub.online_or_away_count());
        // Vanilla reads pauseWhenEmptySeconds on every tick, so management changes take effect
        // without restarting the server.
        let pause_after = state.pause_when_empty_seconds.wrapping_mul(20);
        let paused = count_empty_tick(
            &mut state.empty_ticks,
            pause_after,
            players,
            self.pregen_level().is_some(),
            self.clock.sprinting(),
        );
        state.paused = paused;
        self.give_memory_back_when_empty(state, players, Instant::now());
        if paused && state.empty_ticks == pause_after {
            log(
                "INFO",
                &format!(
                    "Server empty for {} seconds, pausing",
                    state.pause_when_empty_seconds
                ),
            );
            // The pause transition is an autosave, not a forced /save-all.
            if auto_save(state) {
                self.save_game_if_storage_healthy(true)?;
            }
        }
        if !paused && !auto_save(state) {
            // `MinecraftServer.autoSave` keeps its schedule while every level's
            // `noSave` flag is set, but writes nothing. The tick below counts down
            // once, so reset one tick early when this save would have been due.
            if self.ticks_until_autosave <= 1 {
                self.ticks_until_autosave = self.next_autosave_interval() + 1;
            }
        }
        Ok(paused)
    }

    // `MinecraftServer.tickServer`: a pause keeps connections running.
    // Horizon also collects outstanding chunk work without simulation.
    // `MinecraftServer.runServer` catches what the tick throws, writes the crash
    // report and still stops the server (saves). A panic here does the same.
    fn measure_dedicated_tick(
        &mut self,
        state: &mut ServerState,
        paused: bool,
    ) -> TickResult<MeasuredTick> {
        // What Parallel Tick's Auto measures: the server tick alone. The readings start here,
        // after the console, the control socket and the pause/autosave bookkeeping above, and
        // not at `tick_start` (the top of the turn), which covers all of that for /tick query.
        let began = Instant::now();
        let tick_cpu = horizon_client::spans::thread_cpu();
        let slow_ms = state.perf.slow_threshold_ms();
        let capturing = state.perf.capturing();
        let mut tick_detail = None;
        let ticked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut detail = |timing: TickTiming| {
                if capturing || timing.wall_ms > slow_ms {
                    tick_detail = Some(TickDetail {
                        cpu_ms: timing.cpu_ms,
                        spans: timing.raw,
                    });
                }
            };
            match &mut state.report {
                Some(recording) => {
                    let sampled = recording.sample_next();
                    tick_profile::set_sampling(sampled);
                    let ticked = self.tick_server_spans(paused, |timing| {
                        recording.add(sampled);
                        detail(timing)
                    });
                    tick_profile::set_sampling(false);
                    ticked
                }
                None => self.tick_server_spans(paused, detail),
            }
        }));
        match ticked {
            Ok(Ok(())) => {}
            Ok(Err(err)) => return Err(TickFailure::Error(err)),
            Err(payload) => return Err(TickFailure::Panic(panic_message(payload.as_ref()))),
        }
        // The tick method's measured span, for the tick-time sample
        // logged at the end of the turn below (logFullTickTime's
        // partials are read off the same span in vanilla).
        let tick_method = began.elapsed();
        if !paused {
            // Parallel Tick's Auto decides here, between ticks, how the next one runs, as it
            // does on the integrated server. A paused tick does no work to measure, so it feeds
            // nothing.
            horizon_client::parallel::after_tick(
                began.elapsed().as_secs_f32() * 1000.0,
                horizon_client::spans::thread_cpu()
                    .zip(tick_cpu)
                    .map(|(end, start)| (end - start).as_secs_f32() * 1000.0),
            );
        }
        Ok(MeasuredTick {
            began,
            method: tick_method,
            detail: tick_detail,
        })
    }

    fn drain_dedicated_tick(&mut self, state: &mut ServerState) {
        if let Some(host) = self.lan.as_mut() {
            host.hub.drain_provenance_alerts();
            host.hub.drain_provenance_reports(|line| log("INFO", line));
        }
        if state.report.as_ref().is_some_and(report::Recording::done) {
            self.finish_perf_capture(state, StopReason::Normal);
        }
        self.serve_perf_requests(state);
        let done = report::log_saved(&mut state.perf, false);
        self.perf_captures_done(done);
        // DedicatedServer.sendLowDiskSpaceWarning: the operators hear of it
        // (no window drains the toasts here).
        if horizon_client::chunk_io::take().low_disk_space
            && let Some(host) = self.lan.as_ref()
        {
            host.hub.send_low_disk_space_warning();
        }
        self.kick_idle_players();
    }
}
