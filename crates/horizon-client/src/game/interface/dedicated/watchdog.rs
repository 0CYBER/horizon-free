// Included in dedicated/mod.rs to preserve its existing module scope.

/// What the tick loop tells `ServerWatchdog`: when the tick in progress was
/// due (`getNextTickTime`), how long a tick is, and whether the server runs.
struct Watchdog {
    /// The thread running the ticks, whose stack the report carries.
    server: horizon_threads::stack_dump::Watched,
    base: Instant,
    next_nanos: AtomicU64,
    tick_nanos: AtomicU64,
    running: AtomicBool,
    /// The tick loop's last snapshot of the random tick rate and the level
    /// stats (`ServerWatchdog.run`'s "Performance stats"), taken before the
    /// tick it is about to run: the watchdog thread cannot ask a stuck
    /// server thread for them. Seeded with the vanilla default rate until
    /// the first snapshot lands.
    stats: Mutex<(String, String)>,
}

/// Stop monitoring on every exit from the tick loop, including an error or panic.
struct StopWatchdog(Option<Arc<Watchdog>>);

impl Drop for StopWatchdog {
    fn drop(&mut self) {
        if let Some(watchdog) = &self.0 {
            watchdog.running.store(false, Ordering::Relaxed);
        }
    }
}

impl Watchdog {
    /// `DedicatedServer.initServer`: a thread that stops a server whose tick
    /// runs `max_tick_time` ms past its due time; none when that is 0 or less.
    /// Started from the thread that runs the ticks.
    fn start(max_tick_time: i64) -> Option<Arc<Self>> {
        let max = Duration::from_millis(u64::try_from(max_tick_time).ok().filter(|m| *m > 0)?);
        let watchdog = Arc::new(Self {
            server: horizon_threads::stack_dump::Watched::current(),
            base: Instant::now(),
            next_nanos: AtomicU64::new(0),
            tick_nanos: AtomicU64::new(50_000_000),
            running: AtomicBool::new(true),
            stats: Mutex::new(("3".to_owned(), String::new())),
        });
        let shared = watchdog.clone();
        std::thread::Builder::new()
            .name("Server Watchdog".into())
            .spawn(move || shared.run(max))
            .ok()?;
        Some(watchdog)
    }
    /// The tick loop's fresh watchdog snapshot: the random tick rate and the
    /// level stats, as `ServerWatchdog.run` reads them from the server.
    fn set_stats(&self, random_tick_rate: String, level_stats: String) {
        *self.stats.lock().unwrap_or_else(|e| e.into_inner()) = (random_tick_rate, level_stats);
    }
    /// The tick loop is about to run the tick due at `next`.
    fn tick_due(&self, next: Instant, tick: Duration) {
        let nanos = next.saturating_duration_since(self.base).as_nanos();
        self.next_nanos
            .store(u64::try_from(nanos).unwrap_or(u64::MAX), Ordering::Relaxed);
        let tick = u64::try_from(tick.as_nanos()).unwrap_or(u64::MAX);
        self.tick_nanos.store(tick, Ordering::Relaxed);
    }
    /// `ServerWatchdog.run`.
    fn run(&self, max: Duration) {
        let max = u64::try_from(max.as_nanos()).unwrap_or(u64::MAX);
        while self.running.load(Ordering::Relaxed) {
            let next = self.next_nanos.load(Ordering::Relaxed);
            let now = u64::try_from(self.base.elapsed().as_nanos()).unwrap_or(u64::MAX);
            let behind = now.saturating_sub(next);
            if behind > max {
                // ServerWatchdog: the server thread's stack first, while it is still stuck.
                let stack = self.server.stack(Duration::from_secs(5));
                let took = format!("{:.2}", behind as f32 / 1e9);
                let should = format!(
                    "{:.2}",
                    self.tick_nanos.load(Ordering::Relaxed) as f32 / 1e9
                );
                log_from(
                    "Server Watchdog",
                    "ERROR",
                    &format!("A single server tick took {took} seconds (should be max {should})"),
                );
                log_from(
                    "Server Watchdog",
                    "ERROR",
                    "Considering it to be crashed, server will forcibly shutdown.",
                );
                let message = format!(
                    "ServerWatchdog detected that a single server tick took {took} seconds (should be max {should})"
                );
                // The snapshot's random_tick_speed and level stats, taken by
                // the tick loop before it hung.
                let (random_tick_rate, level_stats) =
                    self.stats.lock().unwrap_or_else(|e| e.into_inner()).clone();
                match horizon_client::crash::report_watchdog(
                    std::path::Path::new("."),
                    "server",
                    message,
                    stack,
                    random_tick_rate,
                    level_stats,
                ) {
                    Some(path) => log_from(
                        "Server Watchdog",
                        "ERROR",
                        &format!(
                            "This crash report has been saved to: {}",
                            path.canonicalize().unwrap_or(path).display()
                        ),
                    ),
                    None => log_from(
                        "Server Watchdog",
                        "ERROR",
                        "We were unable to save this crash report to disk.",
                    ),
                }
                std::process::exit(1);
            }
            // Thread.sleep(nextTickTime + maxTickTime - now).
            let wait = (next + max).saturating_sub(now).max(1_000_000);
            std::thread::sleep(Duration::from_nanos(wait));
        }
    }
}

/// `ServerLevel.getTypeCount`: the five commonest types by count, `id:count`
/// joined by commas (vanilla's order for equal counts is its hash map's; the
/// id breaks ties here so a report reads the same from one run to the next).
fn watchdog_type_counts(counts: &[(String, u32)]) -> String {
    let mut sorted: Vec<&(String, u32)> = counts.iter().filter(|(_, n)| *n > 0).collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    sorted
        .iter()
        .take(5)
        .map(|(id, n)| format!("{id}:{n}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// One level's watchdog stats line (`ServerLevel.getWatchdogStats`), on
/// Horizon's counters: vanilla's first entity field and its chunk-source
/// `E:` are the entity manager's internal counts, which Horizon does not
/// keep, so the entity total stands in for them. Vanilla counts a level's
/// players inside that same entity total and type list, so the placed
/// player count joins the registry counts as `minecraft:player`.
fn watchdog_level_line(
    dimension: &str,
    players: usize,
    entities: &[(String, u32)],
    block_entities: &[(String, u32)],
    block_ticks: usize,
    fluid_ticks: usize,
    chunks: u32,
) -> String {
    let mut all_entities: Vec<(String, u32)> = entities.to_vec();
    if players > 0 {
        all_entities.push(("minecraft:player".to_owned(), players as u32));
    }
    let entities_total: u32 = all_entities.iter().map(|(_, n)| *n).sum();
    let block_entities_total: u32 = block_entities.iter().map(|(_, n)| *n).sum();
    format!(
        "{dimension}: players: {players}, entities: {entities_total} [{}], \
         block_entities: {block_entities_total} [{}], block_ticks: {block_ticks}, \
         fluid_ticks: {fluid_ticks}, chunk_source: Chunks[S] W: {chunks} E: {entities_total}",
        watchdog_type_counts(&all_entities),
        watchdog_type_counts(block_entities),
    )
}

impl Game<'_> {
    /// `ServerWatchdog.run`'s "Performance stats" snapshot: the random tick
    /// rate (`GameRules.RANDOM_TICK_SPEED`) and every level's stats
    /// (`MinecraftServer.getAllLevels`, each `dimension: getWatchdogStats`),
    /// joined by `",\n"` as vanilla joins them.
    pub(super) fn watchdog_stats(&self) -> (String, String) {
        let random_tick_rate = self
            .ui
            .rules
            .int_at(horizon_client::gamerules::vanilla::RANDOM_TICK_SPEED)
            .to_string();
        let mut ticks: std::collections::HashMap<String, (usize, usize)> =
            std::collections::HashMap::new();
        ticks.insert(
            self.dim.id().to_owned(),
            (
                self.block_ticks.blocks.count(),
                self.block_ticks.fluids.count(),
            ),
        );
        for (dim, blocks, fluids) in self.levels.parked_tick_counts() {
            ticks.insert(dim.id().to_owned(), (blocks, fluids));
        }
        let mut players: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        if let Some(host) = &self.lan {
            for guest in &host.hub.guests {
                // Only a placed online guest is one of the level's players
                // (`Guest::placed_in`, `ServerLevel.players`): a mod's fake
                // player or an unplaced guest is not counted.
                if guest.placed_in(&guest.dimension) {
                    *players.entry(guest.dimension.to_string()).or_default() += 1;
                }
            }
        }
        let level_stats = self
            .level_counts()
            .iter()
            .map(|level| {
                let (block_ticks, fluid_ticks) =
                    ticks.get(&level.dimension).copied().unwrap_or_default();
                watchdog_level_line(
                    &level.dimension,
                    players.get(&level.dimension).copied().unwrap_or_default(),
                    &level.entities,
                    &level.block_entities,
                    block_ticks,
                    fluid_ticks,
                    level.chunks,
                )
            })
            .collect::<Vec<_>>()
            .join(",\n");
        (random_tick_rate, level_stats)
    }
}
