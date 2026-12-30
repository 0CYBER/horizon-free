// game-module-visibility: pub(crate)
//! The dedicated server (net.minecraft.server.Main and DedicatedServer):
//! `horizon-client --dedicated [--nogui] [--port N] [--world NAME]
//! [--universe DIR] [--initSettings]`. It reads server.properties and
//! eula.txt from the working directory, opens `<universe>/<level-name>` and
//! runs the same game as single player, without a local player: the world,
//! its simulation and the play-state hub that LAN hosting uses, configured
//! from server.properties, with the operator, whitelist and ban lists and a
//! console on standard input.
use super::{Game, Options, lan::LanSettings, world_loading::WorldRequest};
use horizon_client::{
    Result, control,
    lan::{
        LoginGate, NetConfig, NetLog, OnlineMode, hub::HubConfig, viewed_levels::areas as viewed,
    },
    server::{
        eula, profiles,
        properties::{GAME_MODES, ServerProperties, SystemEntropy},
        user_cache::UserCache,
        user_lists::{
            BanEntry, BanList, Change, IpBanList, NameAndId, OpList, WhiteList, format_ban_date,
        },
    },
    text::Text,
};
use horizon_core::nbt::{JavaString, Tag};
use horizon_perf_format::v1::{StopReason, Trigger};
use horizon_protocol::text::translatable;
use mod_api::PermissionLevel;
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

mod backup_recovery;
pub(in crate::game) mod ban_screen;
mod biome_regions;
mod missing_mods;
pub(in crate::game) mod safe_mode;
pub(crate) use missing_mods::is_missing_mods_refusal;
pub(super) mod events;
mod management;
pub(super) mod report;
mod status;
mod transfer;
mod virtual_op;

/// Records one of the management protocol's world-upgrade events for the supervisor to forward.
pub(in crate::game) fn record_world_upgrade(kind: &str, fields: serde_json::Value) {
    events::record_server(kind, fields);
}

/// Serves the event poll while the dedicated server is still preparing its first world. The
/// normal control loop cannot run until the first game tick, but the supervisor polls this endpoint
/// during `Starting` so it can forward upgrade progress as it happens.
struct StartupControl {
    stop: Arc<AtomicBool>,
    returned: mpsc::Receiver<control::Server>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// The supervisor polls every 250 ms. Keep the temporary endpoint alive long enough for a final
/// failed-upgrade event to be observed before startup returns without entering the tick loop.
const STARTUP_FAILURE_EVENT_DRAIN: Duration = Duration::from_millis(350);

impl StartupControl {
    fn start(server: control::Server) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let (return_server, returned) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("dedicated-startup-control".into())
            .spawn(move || {
                while !worker_stop.load(Ordering::Relaxed) {
                    let Some(request) = server.try_recv() else {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    };
                    let reply = match request.line.trim().split_once(' ') {
                        Some(("server-events", since)) => {
                            events::since(since.trim().parse().unwrap_or(0)).to_string()
                        }
                        _ => serde_json::json!({
                            "error": "the dedicated server is still starting"
                        })
                        .to_string(),
                    };
                    let _ = request.reply.send(reply);
                }
                let _ = return_server.send(server);
            })?;
        Ok(Self {
            stop,
            returned,
            thread: Some(thread),
        })
    }

    fn finish(mut self, drain_failure_event: bool) -> Option<control::Server> {
        if drain_failure_event {
            std::thread::sleep(STARTUP_FAILURE_EVENT_DRAIN);
        }
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.returned.recv().ok()
    }
}

impl Drop for StartupControl {
    fn drop(&mut self) {
        if self.thread.is_some() {
            // An error can return before the tick loop takes over. Give the supervisor's
            // 250 ms poller one last chance to fetch the event that ended startup.
            std::thread::sleep(STARTUP_FAILURE_EVENT_DRAIN);
        }
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
            let _ = self.returned.recv();
        }
    }
}

/// Ensures the progress watcher stops if the world fixer panics before the normal join path.
pub(in crate::game) struct StopUpgradeWatcher<'a>(pub(in crate::game) &'a AtomicBool);

impl<'a> StopUpgradeWatcher<'a> {
    pub(in crate::game) fn new(stop: &'a AtomicBool) -> Self {
        Self(stop)
    }
}

impl Drop for StopUpgradeWatcher<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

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

#[cfg(test)]
mod watchdog_stats_tests {
    use super::watchdog_level_line;

    /// `ServerLevel.getWatchdogStats`' template with the five commonest
    /// types (`getTypeCount`): counts descending, ties by id.
    #[test]
    fn a_level_stats_line_matches_the_vanilla_template() {
        let line = watchdog_level_line(
            "minecraft:overworld",
            2,
            &[
                ("minecraft:pig".into(), 2),
                ("minecraft:cow".into(), 5),
                ("minecraft:sheep".into(), 5),
                ("minecraft:zombie".into(), 1),
                ("minecraft:chicken".into(), 3),
                ("minecraft:bat".into(), 4),
                ("minecraft:slime".into(), 9),
            ],
            &[("minecraft:chest".into(), 7)],
            3,
            4,
            9,
        );
        // The 2 players join the entity total (29 + 2) as vanilla counts
        // them inside it, but fall below the five commonest types.
        assert_eq!(
            line,
            "minecraft:overworld: players: 2, entities: 31 \
             [minecraft:slime:9,minecraft:cow:5,minecraft:sheep:5,minecraft:bat:4,minecraft:chicken:3], \
             block_entities: 7 [minecraft:chest:7], block_ticks: 3, \
             fluid_ticks: 4, chunk_source: Chunks[S] W: 9 E: 31"
        );
    }
}

/// What the startup read before the game's resources were loaded.
struct Setup {
    props: ServerProperties,
    universe: PathBuf,
    level_name: String,
    port: Option<u16>,
    started: Instant,
    /// `--allowMissingMods`: open a world whose saved mods are missing (`missing_mods`).
    allow_missing_mods: bool,
    /// `--safeMode`: load the world with the vanilla data pack only (`safe_mode`).
    safe_mode: bool,
    /// `--bonusChest`: a new world gets the spawn bonus chest (`Main.createNewWorldData`).
    bonus_chest: bool,
    /// `--forceUpgrade` or `--recreateRegionFiles`: upgrade an existing world before the server starts.
    force_upgrade: Option<ForceUpgrade>,
    /// Until the server is ready. An upgrade goes through the whole world, so it keeps none.
    kept_pages: Option<horizon_threads::KeptPages>,
}

/// `Main.forceUpgrade`'s options: `--eraseCache` and `--recreateRegionFiles`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ForceUpgrade {
    erase_cache: bool,
    recreate_region_files: bool,
}

impl ForceUpgrade {
    /// `Main.main`: `options.has(forceUpgrade) || recreateRegionFilesValue` runs the upgrade;
    /// `--eraseCache` alone does nothing.
    fn requested(force: bool, erase_cache: bool, recreate_region_files: bool) -> Option<Self> {
        (force || recreate_region_files).then_some(Self {
            erase_cache,
            recreate_region_files,
        })
    }
}

/// `Main.main` on an existing world, with `--forceUpgrade` or `--recreateRegionFiles`: the checks
/// and file fixes `Main` runs first, then [`force_upgrade`], holding the world's `session.lock`
/// as vanilla's `LevelStorageAccess` does. A world the open refuses (level data that does not read,
/// another series) is left untouched: the open below refuses it as before.
fn force_upgrade_existing_world(
    world_dir: &Path,
    upgrade: ForceUpgrade,
    _lock: &horizon_client::save::SessionLock,
) -> Result<()> {
    // A native world is refused before anything reads or writes it further: its
    // `level.dat` is a guard, not level data to upgrade. The caller holds the
    // session lock (and, for an Anvil world, has already recovered or refused
    // unreadable level data) before this runs.
    horizon_world::world_storage::require_anvil(world_dir, "force a world upgrade")?;
    if horizon_client::save::incompatible_version(world_dir).is_some() {
        return Ok(());
    }
    // `DataFixers.getFileFixer().fix`: an older world is brought to the current layout first.
    horizon_client::save::upgrade_older_world(world_dir)?;
    force_upgrade(world_dir, upgrade, Duration::from_secs(1));
    Ok(())
}

/// `Main.forceUpgrade`: runs a `WorldUpgrader` to the end, logging its status whenever it changes
/// and the share of chunks done every `interval` (vanilla's `Thread.sleep(1000L)`).
fn force_upgrade(world_dir: &Path, upgrade: ForceUpgrade, interval: Duration) {
    use horizon_world::datafix::world_upgrader::{WorldUpgrader, world_dimensions};
    log_from("main", "INFO", "Forcing world upgrade!");
    let mut upgrader = WorldUpgrader::new(
        world_dir,
        world_dimensions(world_dir),
        upgrade.erase_cache,
        upgrade.recreate_region_files,
    );
    let mut last_status = None;
    while !upgrader.is_finished() {
        // `UpgradeStatusTranslator` hands out one component per status: a new key is a new status.
        let status = upgrader.status_key();
        if last_status.as_ref() != Some(&status) {
            let key = upgrader.status_key();
            let line = missing_mods::in_english(|| {
                horizon_client::lang::get_or(&key, horizon_client::title::status_fallback(&key))
            });
            log_from("main", "INFO", &line);
            last_status = Some(status);
        }
        let total = upgrader.total_chunks();
        if total > 0 {
            let done = upgrader.converted() + upgrader.skipped();
            // Mth.floor((float)done / totalChunks * 100.0F)
            let percent = (done as f32 / total as f32 * 100.0).floor() as i32;
            log_from(
                "main",
                "INFO",
                &format!("{percent}% completed ({done} / {total} chunks)..."),
            );
        }
        std::thread::sleep(interval);
    }
    // `close`.
    upgrader.cancel();
}
/// Whether `horizon-server` runs this game, and so starts it again after a `/restart`.
pub(super) fn supervised() -> bool {
    std::env::var_os(super::launch_api::SUPERVISED_ENV).is_some_and(|v| !v.is_empty())
}

/// `/restart` (Horizon's own, on a server `horizon-server` runs): like `/stop`, then the process exits
/// with a code that asks the supervisor to start the game again. `stop` is the server loop's flag.
/// Unsupervised nothing would start the game again, so it says so and stops nothing.
pub(super) fn request_restart(supervised: bool, stop: &mut bool) -> Text {
    if !supervised {
        return Text::translate("horizon.commands.restart.unsupervised", &[]);
    }
    super::exit_code::set_restart_requested();
    *stop = true;
    Text::translate("horizon.commands.restart.restarting", &[])
}

/// `DedicatedServer.convertOldUsers`: each of OldUsersConverter's conversions
/// in vanilla's order (user bans, IP bans, ops, whitelist, the world's old
/// player files), each tried up to three times with `waitForRetry`'s five
/// seconds between tries. True when any of them ended converted (one with
/// nothing to convert counts), as vanilla's `||` of the five.
fn convert_old_users(props: &ServerProperties, world_dir: &Path) -> bool {
    use horizon_server_files::old_users;
    let online = props.online_mode;
    let retried = |what: &str, convert: &mut dyn FnMut() -> bool| {
        for tries in 0..3 {
            if tries > 0 {
                log(
                    "WARN",
                    &format!(
                        "Encountered a problem while converting the {what}, retrying in a few seconds"
                    ),
                );
                std::thread::sleep(Duration::from_secs(5));
            }
            if convert() {
                return true;
            }
        }
        false
    };
    let users = retried("user banlist", &mut || {
        old_users::convert_user_banlist(online)
    });
    let ips = retried("ip banlist", &mut || {
        old_users::convert_ip_banlist_in(Path::new("."))
    });
    let ops = retried("op list", &mut || {
        old_users::convert_ops_list(online, props.op_permission_level)
    });
    let white = retried("whitelist", &mut || old_users::convert_white_list(online));
    let players = retried("player save files", &mut || {
        let mut resolved = Vec::new();
        let converted = old_users::convert_players_in(world_dir, online, &mut resolved);
        // The callback's `nameToIdCache().add` for each profile found.
        if let Some(cache) = USER_CACHE.lock().unwrap().as_mut() {
            for user in resolved {
                cache.add(user);
            }
        }
        converted
    });
    users || ips || ops || white || players
}

static SETUP: OnceLock<Mutex<Option<Setup>>> = OnceLock::new();

/// The world the dedicated server is about to open, for the data preload beside the resource
/// load: `None` in safe mode, which reads none of the world's packs, and for a new world with data
/// packs waiting in its folder, whose selection is only made when it is created.
pub(in crate::game) fn setup_world_dir() -> Option<PathBuf> {
    let setup = SETUP.get()?.lock().ok()?;
    let setup = setup.as_ref().filter(|setup| !setup.safe_mode)?;
    let dir = std::env::current_dir()
        .ok()?
        .join(&setup.universe)
        .join(&setup.level_name);
    preloadable_world(&dir).then_some(dir)
}

/// Whether the data `dir`'s world opens with is known before the world is opened or made.
fn preloadable_world(dir: &Path) -> bool {
    horizon_client::save::level_dat_path(dir).is_file()
        || std::fs::read_dir(dir.join("datapacks")).map_or(true, |mut packs| packs.next().is_none())
}

/// The preset a new world of this server is made with (`level-type`), before its generator
/// settings are written.
pub(in crate::game) fn setup_level_type() -> Option<String> {
    let setup = SETUP.get()?.lock().ok()?;
    let level_type = setup.as_ref()?.props.level_type.as_str();
    // The two old names `resolve_world_preset` takes too.
    let level_type = match level_type {
        "default" => "normal",
        "largebiomes" => "large_biomes",
        other => other,
    };
    let id = horizon_core::identifier::Identifier::parse(level_type).ok()?;
    Some(id.to_string())
}

/// The new world this server is about to make, for the terrain made while it starts: `None` for a
/// world that exists, or that has chunks, and with a structure seed of its own, which its
/// generator only gets when it opens.
pub(in crate::game) fn setup_new_world() -> Option<horizon_client::vanillagen::ahead::NewWorld> {
    let preset = setup_level_type()?;
    let dir = setup_world_dir()?;
    let has_chunks = ["region", "dimensions"]
        .iter()
        .any(|name| dir.join(name).exists());
    if horizon_client::save::level_dat_path(&dir).is_file() || has_chunks {
        return None;
    }
    let setup = SETUP.get()?.lock().ok()?;
    let props = &setup.as_ref()?.props;
    if parse_feature_seed_salt(props.raw.get(STRUCTURE_SEED_SALT_PROPERTY)) != Ok(0) {
        return None;
    }
    Some(horizon_client::vanillagen::ahead::NewWorld {
        seed: props.seed,
        preset,
        structures: props.generate_structures,
        // The first player's view and the neighbours its chunks read, up to the default view
        // distance: each chunk made ahead is kept in memory until a player comes.
        radius: props.view_distance.clamp(2, 10) + 3,
    })
}
/// usercache.json (Services.nameToIdCache): used by the server thread only.
static USER_CACHE: Mutex<Option<UserCache>> = Mutex::new(None);

/// PlayerList.placeNewPlayer: a player who joined is cached (and the file saved).
pub(super) fn player_joined(id: u128, name: &str) {
    if let Some(cache) = USER_CACHE.lock().unwrap().as_mut() {
        cache.add(NameAndId {
            id,
            name: name.to_owned(),
        });
    }
}

/// `Services.create` for an integrated server: its `nameToIdCache` is the
/// `usercache.json` of the game directory the client was created with, and
/// the integrated server's joins fill it as a dedicated server's do.
pub(super) fn install_user_cache(cache: UserCache) {
    *USER_CACHE.lock().unwrap() = Some(cache);
}

/// `Services.create`'s load for an integrated server: the game directory's
/// `usercache.json`, with the warnings Main logs.
pub(super) fn load_integrated_user_cache(dir: &std::path::Path) {
    let (cache, warnings) = UserCache::load(dir.join("usercache.json"));
    for warning in warnings {
        log_from("main", "WARN", &warning);
    }
    install_user_cache(cache);
    // A legacy mob owner's name converts over this cache first
    // (`convertMobOwnerIfNecessary`): a name known only from an earlier
    // session's file converts to its cached UUID, not the offline one.
    horizon_client::save::install_legacy_owner_cache(user_cache_legacy_owner_uuid);
}

/// The installed user cache's player by legacy owner name (any case),
/// while their entry hasn't expired: the cache check of
/// `convertMobOwnerIfNecessary` (`Services.nameToIdCache().get`).
pub(crate) fn user_cache_legacy_owner_uuid(name: &str) -> Option<u128> {
    let guard = USER_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .as_ref()
        .and_then(|cache| user_cache_legacy_owner_uuid_in(cache, name))
}

fn user_cache_legacy_owner_uuid_in(cache: &UserCache, name: &str) -> Option<u128> {
    cache.find_by_name(name).map(|user| user.id)
}

/// The integrated server stopped: its cache goes with it, so the next
/// world's load (or a dedicated one's) is the only one speaking.
pub(super) fn clear_user_cache() {
    *USER_CACHE.lock().unwrap() = None;
}

/// A player in the user cache by id, on a dedicated server.
pub(super) fn cached_user_by_id(id: u128) -> Option<NameAndId> {
    USER_CACHE.lock().unwrap().as_mut()?.get_by_id(id)
}

/// A player in the user cache by name (any case) while their entry hasn't expired, on a
/// dedicated server: no profile lookup, no offline player.
pub(super) fn cached_user_by_name(name: &str) -> Option<NameAndId> {
    USER_CACHE.lock().unwrap().as_ref()?.find_by_name(name)
}

/// `OldUsersConverter.convertMobOwnerIfNecessary` for a legacy owner name
/// (`EntityReference.readWithOldOwnerConversion`): the dedicated server's
/// name-to-id cache (`CachedUserNameToIdResolver.get`), which lower-cases
/// the name first, then asks the profile service for a valid name in both
/// modes (`lookupGameProfile` always asks the repository; `Main` and
/// `Services.create` always build the real one) and only then takes the
/// offline player, on an offline-mode server, for a name nobody answered
/// for — and caches the answer either way. A name nobody knows, or an
/// invalid one, on an online-mode server is nobody. Installed at startup
/// (`install_legacy_owner_resolver`); single player resolves no name
/// through here and takes its session's known players first, then the
/// installed user cache (the integrated usercache.json,
/// `user_cache_legacy_owner_uuid`), then the offline player, as vanilla's
/// cache-then-singleplayer branches (the profile lookup on a cache miss
/// is still a gap there: `rest-019`). The caller has already taken a
/// UUID spelling, as vanilla's codec read takes it first.
pub(crate) fn legacy_mob_owner_uuid(name: &str) -> Option<u128> {
    let mut guard = USER_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match guard.as_mut() {
        Some(cache) => legacy_mob_owner_uuid_in(cache, name),
        // No cache is installed before the dedicated server starts it: the
        // offline player of the lower-cased name, as the resolver's
        // unknown-profile answer.
        None => Some(horizon_protocol::crypto::offline_uuid(&name.to_lowercase())),
    }
}

/// `CachedUserNameToIdResolver.get` over `cache`: `UserCache::get_by_name`,
/// whose lookup is the profile service in both modes (asked again when the
/// services give no answer) and whose offline fallback is `get_by_name`'s,
/// taken only when they answer nobody. The cache guard is held across the
/// lookup, as vanilla's synchronous cache get holds its own; restructuring
/// `UserCache` to look up outside the lock is a follow-up.
fn legacy_mob_owner_uuid_in(cache: &mut UserCache, name: &str) -> Option<u128> {
    legacy_mob_owner_uuid_with(cache, name, |lower| {
        profiles::look_up_by_name_patiently(
            &profiles::discovery_url(),
            lower,
            profiles::LOOKUP_RETRY_DELAY,
        )
        .ok()?
    })
    .map(|user| user.id)
}

/// `legacy_mob_owner_uuid_in` over a given profile lookup (the tests').
fn legacy_mob_owner_uuid_with(
    cache: &mut UserCache,
    name: &str,
    lookup: impl FnOnce(&str) -> Option<NameAndId>,
) -> Option<NameAndId> {
    cache.get_by_name(name, lookup)
}

/// `server.toml`'s `[anticheat]`, beside server.properties when horizon-server runs the game; the
/// default (on) without the file or the section, off (with an error logged) when the section is wrong.
fn load_anticheat() -> horizon_anticheat::Config {
    let Ok(text) = std::fs::read_to_string("server.toml") else {
        return Default::default();
    };
    match horizon_anticheat::Config::from_server_toml(&text) {
        Ok(config) => {
            if config.enabled {
                log(
                    "INFO",
                    "Anticheat on (server.toml [anticheat]; enabled = false turns it off)",
                );
            }
            config
        }
        Err(e) => {
            log(
                "ERROR",
                &format!("server.toml: {e}; the anticheat stays off"),
            );
            horizon_anticheat::Config {
                enabled: false,
                ..Default::default()
            }
        }
    }
}

/// `server.toml`'s `[chat_filter]`, through the word list the executable installed
/// (`horizon_server_files::chat_guard`): none without one. Only `text_allowed` asks it.
fn load_chat_filter() -> Option<Box<dyn horizon_server_files::chat_guard::ChatGuard>> {
    let text = std::fs::read_to_string("server.toml").unwrap_or_default();
    let loaded = horizon_server_files::chat_guard::load(&text, std::path::Path::new("."));
    // Its "Chat filter on" line would say chat is filtered: only problems are told
    // (`chat_filter_warning` says what the list still does).
    for (level, line) in loaded.log.iter().filter(|(level, _)| *level != "INFO") {
        log(level, line);
    }
    loaded.guard
}

fn take_dedicated_worker_limit() -> Option<horizon_threads::server_core::WorkerQuota> {
    let quota = horizon_threads::server_core::take_worker_quota()?;
    log::info!(
        "Horizon: dedicated region workers are constrained to CPUs {:?}",
        quota.cpus()
    );
    Some(quota)
}

/// `server.toml`'s `[antidupe]`: none without the file or with anti-dupe off. Enabled but unable to
/// run (the section doesn't parse, the ledger doesn't open, no loader) stops the start: running on
/// without it would leave the server unguarded while its operator believes it guarded.
fn load_provenance(world_dir: &Path) -> Result<Option<Arc<dyn horizon_core::provenance::Sink>>> {
    load_provenance_from(Path::new("server.toml"), world_dir)
}

/// Starts reading what [`load_provenance`] will need beside the resource load. It reports
/// nothing: the load itself does, and stops the start where it did.
pub(in crate::game) fn preload_provenance(world_dir: &Path) {
    if let Ok(text) = std::fs::read_to_string("server.toml") {
        horizon_core::provenance::preload(&text, world_dir);
    }
}

/// [`load_provenance`] from `file`. Only a missing file means no anti-dupe: one that can't be read
/// (permissions, an I/O error, not UTF-8) may well enable it, so the start stops and says why.
fn load_provenance_from(
    file: &Path,
    world_dir: &Path,
) -> Result<Option<Arc<dyn horizon_core::provenance::Sink>>> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "Horizon antidupe: can't read {}: {e}. It may enable [antidupe], so the server \
                 won't start without knowing; fix the file's permissions or contents",
                file.display()
            )
            .into());
        }
    };
    let loaded = horizon_core::provenance::load(&text, world_dir);
    Ok(provenance_from(&text, loaded)?)
}

fn provenance_from(
    text: &str,
    loaded: horizon_core::provenance::Loaded,
) -> std::result::Result<Option<Arc<dyn horizon_core::provenance::Sink>>, String> {
    use horizon_core::provenance::Loaded;
    let refuse = |why: String| {
        Err(format!(
            "Horizon antidupe: {why}. server.toml enables [antidupe] but it can't run, so the \
             server won't start without it; fix the section, or set enabled = false to run \
             without anti-dupe"
        ))
    };
    match loaded {
        Loaded::Disabled => Ok(None),
        Loaded::Active(sink) => {
            log::info!(
                "Horizon antidupe: on ({}), observing item provenance",
                antidupe_summary(text)
            );
            Ok(Some(sink))
        }
        Loaded::MissingLoader => {
            let enabled = toml::from_str::<toml::Table>(text)
                .ok()
                .and_then(|table| table.get("antidupe")?.get("enabled")?.as_bool());
            if enabled == Some(true) {
                refuse("no loader is installed in this build".into())
            } else {
                Ok(None)
            }
        }
        Loaded::Error(err) => refuse(err),
        _ => Ok(None),
    }
}

/// `[antidupe]`'s mode and tracking, as the start reports them (the defaults where unset).
fn antidupe_summary(text: &str) -> String {
    let table = toml::from_str::<toml::Table>(text).ok();
    let section = table.as_ref().and_then(|table| table.get("antidupe"));
    let value = |key: &str, default: &str| {
        section
            .and_then(|section| section.get(key)?.as_str())
            .unwrap_or(default)
            .to_owned()
    };
    format!(
        "mode={}, track={}",
        value("mode", "alert"),
        value("track", "unstackable")
    )
}

/// A server without the chat_guard mod is told at each start that nothing filters its chat.
fn warn_removed_filter() {
    let text = std::fs::read_to_string("server.toml").unwrap_or_default();
    if let Some(warning) = chat_filter_warning(&text, running) {
        log("WARN", &warning);
    }
}

/// Whether the mod `id` is one the server runs: installed and switched on (a mod that did not start is
/// in the package list, not among the installed ones).
fn running(id: &str) -> bool {
    mod_api::__private::mod_index(id).is_some_and(mod_api::__private::mod_index_on)
}

/// What a server is told at each start about filtering, from its `server.toml` and the mods
/// `installed`: nothing once the chat_guard mod is, or once `[chat_filter] enabled = false` says no
/// filter is wanted.
fn chat_filter_warning(server_toml: &str, installed: impl Fn(&str) -> bool) -> Option<String> {
    let off = toml::from_str::<toml::Table>(server_toml).is_ok_and(|t| {
        t.get("chat_filter")
            .and_then(|section| section.get("enabled"))
            .and_then(toml::Value::as_bool)
            == Some(false)
    });
    if off || installed("chat_guard") {
        return None;
    }
    Some(
        "Chat, message commands, signs, books and anvil names are not filtered: Horizon's own filter \
         moved to the chat_guard server mod from horizon-mods; install it to filter them \
         (docs/mutes.md#filtering-chat). Horizon's word list ([chat_filter]) still answers mods \
         that ask text_allowed, and nothing else; `enabled = false` under [chat_filter] in \
         server.toml silences this and turns that list off too."
            .to_owned(),
    )
}

/// Mutes and `/tempban` are the `punishments` server mod's now. What a server says at each start while
/// it still has their data, which stays where it is for the mod to import: a mutes file that still holds
/// a mute that hasn't ended (a file it can't read or parse counts; only a missing one is no file),
/// whatever is installed, as the mod moves the file once its import has succeeded; and, without the
/// mod, every temporary ban still running, whoever its free-form source names.
fn removed_moderation_warning(
    mutes_file: &std::path::Path,
    bans: &BanList,
    now: i64,
    installed: impl Fn(&str) -> bool,
) -> Option<String> {
    let mut found = Vec::new();
    let held = old_mutes(mutes_file, now);
    if let Some(held) = &held {
        found.push(format!(
            "chat-filter-mutes.json, with {held} (those players are not muted until the mod has imported it)"
        ));
    }
    if !installed("punishments") {
        let timed = bans
            .entries()
            .iter()
            .filter(|ban| ban.expires.is_some_and(|end| end > now))
            .count();
        if timed > 0 {
            found.push(format!(
                "{timed} temporary ban(s) in banned-players.json (they still hold and end on time)"
            ));
        }
    }
    // A running temporary ban may be another mod's (its source is free-form): only old mutes are
    // certainly the old commands' data.
    let advice = if installed("punishments") {
        "the punishments mod hasn't imported the mutes yet (it moves the file once it has; see its log)"
    } else if held.is_some() {
        "install the punishments server mod from horizon-mods, which imports the old data"
    } else {
        "if these came from the old /tempban, install the punishments server mod from horizon-mods, \
         which manages them"
    };
    (!found.is_empty()).then(|| {
        format!(
            "Mutes and /tempban are no longer built into Horizon: {advice} (docs/mutes.md). Left in place for it: {}",
            found.join("; ")
        )
    })
}

/// How many mutes that haven't ended at `now` the old mutes file holds, in words; None without the
/// file or with none left. A file it can't read is told with the error.
fn old_mutes(mutes_file: &std::path::Path, now: i64) -> Option<String> {
    let text = match std::fs::read_to_string(mutes_file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(format!("mutes it can't read ({e})")),
    };
    let active = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|file| {
            let mutes = file.get("mutes")?.as_array()?;
            Some(
                mutes
                    .iter()
                    .filter(|mute| match mute.get("until") {
                        None | Some(serde_json::Value::Null) => true,
                        Some(until) => until.as_i64().is_none_or(|until| now < until),
                    })
                    .count(),
            )
        });
    match active {
        Some(0) => None,
        Some(count) => Some(format!("{count} mute(s) that haven't ended")),
        None => Some("mutes it can't read".to_owned()),
    }
}

/// `server.toml`'s `[combat]` (docs/pvp.md): `legacy = true` resolves melee hits by 1.8.9's rules. Off without
/// the file or the section, and (with an error logged) when the section is wrong.
fn load_combat() -> bool {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Combat {
        #[serde(default)]
        legacy: bool,
    }
    let Ok(text) = std::fs::read_to_string("server.toml") else {
        return false;
    };
    let section = toml::from_str::<toml::Table>(&text)
        .map_err(|e| e.to_string())
        .and_then(|mut t| match t.remove("combat") {
            Some(section) => section
                .try_into::<Combat>()
                .map(|c| c.legacy)
                .map_err(|e| format!("[combat]: {e}")),
            None => Ok(false),
        });
    match section {
        Ok(legacy) => {
            if legacy {
                log(
                    "INFO",
                    "1.8 combat rules on (server.toml [combat]; legacy = false turns them off)",
                );
            }
            legacy
        }
        Err(e) => {
            log(
                "ERROR",
                &format!("server.toml: {e}; fights keep vanilla rules"),
            );
            false
        }
    }
}

/// The `[exploits]` section of a `server.toml` (docs/server.md).
fn parse_exploits(
    text: &str,
) -> std::result::Result<horizon_server_files::exploits::Exploits, String> {
    use horizon_server_files::exploits::Exploits;
    let mut table = toml::from_str::<toml::Table>(text).map_err(|e| e.to_string())?;
    // A rolling /restart keeps the old supervisor alive. It rejects newer
    // [exploits] keys, but forwards scalar [properties] settings.
    let key = "disable_vanilla_chunk_loaders";
    let mut section = table
        .remove("exploits")
        .unwrap_or_else(|| toml::Value::Table(toml::Table::new()));
    if let Some(exploits) = section.as_table_mut()
        && !exploits.contains_key(key)
        && let Some(value @ toml::Value::Boolean(_)) =
            table.get("properties").and_then(|props| props.get(key))
    {
        exploits.insert(key.into(), value.clone());
    }
    section
        .try_into::<Exploits>()
        .map_err(|e| format!("[exploits]: {e}"))
}

/// `server.toml`'s `[exploits]` (docs/server.md): opt-in controls for chunk loading and item
/// duplication. All default to `false` (1:1 vanilla 26.3 parity) without the file or section, and
/// (with an error logged) when the section is invalid.
fn load_exploits() -> horizon_server_files::exploits::Exploits {
    use horizon_server_files::exploits::Exploits;
    let Ok(text) = std::fs::read_to_string("server.toml") else {
        return Exploits::default();
    };
    match parse_exploits(&text) {
        Ok(exploits) => {
            if !exploits.is_default() {
                log(
                    "INFO",
                    &format!(
                        "Exploit toggles active (server.toml [exploits]): disable_rail_duplication={}, disable_carpet_duplication={}, disable_gravity_block_duplication={}, disable_tnt_duplication={}, disable_vanilla_chunk_loaders={}",
                        exploits.disable_rail_duplication,
                        exploits.disable_carpet_duplication,
                        exploits.disable_gravity_block_duplication,
                        exploits.disable_tnt_duplication,
                        exploits.disable_vanilla_chunk_loaders,
                    ),
                );
            }
            exploits
        }
        Err(e) => {
            log(
                "ERROR",
                &format!("server.toml: {e}; using vanilla [exploits] defaults"),
            );
            Exploits::default()
        }
    }
}

/// The supervisor filters server.toml against local owner decisions for this exact
/// engine. Direct launches, stale exports and missing or malformed handoffs grant nothing.
fn load_mod_http() -> horizon_server_files::mod_http::ModHttp {
    use horizon_server_files::mod_http::ModHttp;
    if std::env::var("HORIZON_SUPERVISED").as_deref() != Ok("1") {
        return ModHttp::default();
    }
    let Ok(text) = std::env::var("HORIZON_APPROVED_MOD_HTTP") else {
        return ModHttp::default();
    };
    match serde_json::from_str::<ModHttp>(&text) {
        Ok(rules) if rules.check().is_ok() => rules,
        _ => {
            log(
                "ERROR",
                "Invalid server approval list. Mod HTTP is disabled.",
            );
            ModHttp::default()
        }
    }
}

/// Parsed `[entities]` settings that the dedicated server loads directly from `server.toml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
struct EntitySettings {
    villager_lobotomize: bool,
    villager_lobotomize_check_interval: u32,
    spawn_limits: horizon_server_files::mob_spawning::SpawnLimitsConfig,
    despawn_range_hard: Option<u32>,
    despawn_range_soft: Option<u32>,
}

impl Default for EntitySettings {
    fn default() -> Self {
        Self {
            villager_lobotomize: false,
            villager_lobotomize_check_interval:
                horizon_client::mobs::villager::lobotomy::DEFAULT_INTERVAL,
            spawn_limits: horizon_server_files::mob_spawning::SpawnLimitsConfig::default(),
            despawn_range_hard: None,
            despawn_range_soft: None,
        }
    }
}

/// `server.toml`'s `[entities]` (docs/server.md): `villager_lobotomize`, `[entities.spawn_limits]`,
/// and `despawn_range_hard` / `despawn_range_soft`. Vanilla defaults without the file or section,
/// and (with an error logged) when the section is invalid.
fn load_entities() {
    let text = std::fs::read_to_string("server.toml").unwrap_or_default();
    match parse_entities(&text) {
        Ok(settings) => {
            if settings.villager_lobotomize {
                log(
                    "INFO",
                    &format!(
                        "villagers that cannot move skip their brain, rechecked every {} ticks (server.toml [entities])",
                        settings.villager_lobotomize_check_interval
                    ),
                );
            }
            horizon_client::mobs::villager::lobotomy::configure(
                settings.villager_lobotomize,
                settings.villager_lobotomize_check_interval,
            );
            let limits =
                horizon_client::mobs::spawn_tuning::resolve_spawn_limits(&settings.spawn_limits);
            if !settings.spawn_limits.is_default() {
                log(
                    "INFO",
                    &format!(
                        "natural mob spawn limits: monster={}, creature={}, ambient={}, axolotls={}, underground_water_creature={}, water_creature={}, water_ambient={} (server.toml [entities.spawn_limits])",
                        limits.monster,
                        limits.creature,
                        limits.ambient,
                        limits.axolotls,
                        limits.underground_water_creature,
                        limits.water_creature,
                        limits.water_ambient,
                    ),
                );
            }
            horizon_client::mobs::spawn_tuning::configure_spawn_limits(limits);
            horizon_client::mobs::spawn_tuning::configure_despawn_ranges(
                settings.despawn_range_soft,
                settings.despawn_range_hard,
            );
            if settings.despawn_range_hard.is_some() || settings.despawn_range_soft.is_some() {
                log(
                    "INFO",
                    &format!(
                        "mob despawn ranges: soft={} blocks, hard={} blocks (water_ambient hard={} blocks) (server.toml [entities])",
                        horizon_client::mobs::spawn_tuning::despawn_soft_distance(false),
                        horizon_client::mobs::spawn_tuning::despawn_hard_distance(false),
                        horizon_client::mobs::spawn_tuning::despawn_hard_distance(true),
                    ),
                );
            }
        }
        Err(e) => {
            log(
                "ERROR",
                &format!("server.toml: {e}; using vanilla [entities] defaults"),
            );
            horizon_client::mobs::villager::lobotomy::configure(
                false,
                horizon_client::mobs::villager::lobotomy::DEFAULT_INTERVAL,
            );
            horizon_client::mobs::spawn_tuning::configure_spawn_limits(
                mod_api::SpawnLimits::VANILLA,
            );
            horizon_client::mobs::spawn_tuning::configure_despawn_ranges(None, None);
        }
    }
}

/// The `[entities]` section of a `server.toml`. The section's other keys (`dab`, `max_collisions`)
/// belong to environment-configured settings, so unknown top-level keys are skipped here;
/// `horizon-server` refuses typos when it reads the file, and `[entities.spawn_limits]` always
/// refuses unknown keys.
fn parse_entities(text: &str) -> std::result::Result<EntitySettings, String> {
    let mut table = toml::from_str::<toml::Table>(text).map_err(|e| e.to_string())?;
    let Some(section) = table.remove("entities") else {
        return Ok(EntitySettings::default());
    };
    let e: EntitySettings = section.try_into().map_err(|e| format!("[entities]: {e}"))?;
    if e.villager_lobotomize_check_interval == 0 {
        return Err("[entities]: villager_lobotomize_check_interval must be at least 1".into());
    }
    e.spawn_limits
        .check()
        .map_err(|err| format!("[entities]: {err}"))?;
    horizon_server_files::mob_spawning::check_despawn_ranges(
        e.despawn_range_soft,
        e.despawn_range_hard,
    )
    .map_err(|err| format!("[entities]: {err}"))?;
    Ok(e)
}

/// The secret for Velocity's player information forwarding, from `forwarding.secret` beside server.properties.
/// No file means no forwarding. A file that is empty or can't be read stops the start, because an empty secret
/// would let anyone sign a login, and a typo must not leave a server open that was meant to be behind a proxy.
fn forwarding_secret(online: bool) -> Result<Option<Vec<u8>>> {
    const FILE: &str = "forwarding.secret";
    if !std::path::Path::new(FILE).exists() {
        return Ok(None);
    }
    if online {
        log(
            "WARN",
            "forwarding.secret is ignored: the proxy authenticates the players, so set \"online-mode\" to \"false\".",
        );
        return Ok(None);
    }
    let text = std::fs::read(FILE).map_err(|e| format!("{FILE}: {e}"))?;
    let secret = text.trim_ascii().to_vec();
    if secret.is_empty() {
        return Err(format!(
            "{FILE} is empty: put the proxy's forwarding secret in it, or remove the file"
        )
        .into());
    }
    log(
        "INFO",
        "Velocity player information forwarding is on (forwarding.secret)",
    );
    Ok(Some(secret))
}

/// `MinecraftServer.runServer`'s overload warning for a server `behind` its
/// schedule, in milliseconds and in ticks of `tick`.
fn overload_warning(behind: Duration, tick: Duration) -> String {
    format!(
        "Can't keep up! Is the server overloaded? Running {}ms or {} ticks behind",
        behind.as_millis(),
        behind.as_nanos() / tick.as_nanos().max(1)
    )
}

/// `ServerGamePacketListenerImpl.tick`'s idle kick: a player whose last action is more than
/// `minutes` (`player-idle-timeout`, none when 0 or less) behind, counted here in ticks, is kicked,
/// unless the End poem is showing (`ServerPlayer.wonGame`): its client sends no action until it
/// asks to respawn.
fn idles_out(idle_ticks: u64, minutes: i32, won_game: bool) -> bool {
    let Ok(minutes @ 1..) = u64::try_from(minutes) else {
        return false;
    };
    !won_game && idle_ticks > minutes * 1200
}

/// Log4j's console pattern: `[HH:mm:ss] [thread/LEVEL]: message`.
pub(in crate::game) fn log(level: &str, message: &str) {
    log_from("Server thread", level, message);
}

/// The next line of the console without its line end; None once `from` ends. Bytes that aren't UTF-8
/// become `U+FFFD`, as Java's reader does, so they never end the console.
fn read_console_line(from: &mut impl std::io::BufRead) -> Option<String> {
    let mut line = Vec::new();
    from.read_until(b'\n', &mut line).ok().filter(|n| *n > 0)?;
    let line = String::from_utf8_lossy(&line);
    Some(line.trim_end_matches(['\r', '\n']).to_owned())
}

#[cfg(test)]
mod read_console_line_tests {
    use super::read_console_line;

    #[test]
    fn a_line_that_is_not_utf_8_keeps_the_ones_after_it() {
        let mut input: &[u8] = b"say caf\xe9\r\n\nstop";
        let lines: Vec<String> = std::iter::from_fn(|| read_console_line(&mut input)).collect();
        assert_eq!(lines, ["say caf\u{fffd}", "", "stop"]);
    }
}

/// A line from another of vanilla's threads (the login's User Authenticator).
fn log_from(thread: &str, level: &str, message: &str) {
    let file_level = match level {
        "WARN" => ::log::Level::Warn,
        "ERROR" => ::log::Level::Error,
        _ => ::log::Level::Info,
    };
    horizon_client::logging::write_as(thread, file_level, message);
    CAPTURE.with_borrow_mut(|lines| {
        if let Some(lines) = lines {
            lines.push(message.to_owned());
        }
    });
    // Log4j's %d{HH:mm:ss}: the local time, as in logs/latest.log.
    // The launcher can close its stdout pipe while the server keeps running.
    let _ = writeln!(
        std::io::stdout().lock(),
        "[{}] [{thread}/{level}]: {message}",
        chrono::Local::now().format("%H:%M:%S")
    );
}

thread_local! {
    /// The lines logged while a control request runs a console command.
    static CAPTURE: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f` and returns the lines it logged.
pub(in crate::game) fn capture_log(f: impl FnOnce()) -> Vec<String> {
    // A capture inside another (a mod's console command during a control request) keeps its
    // own lines and leaves the outer one as it was.
    let outer = CAPTURE.replace(Some(Vec::new()));
    // A panic in `f` that a caller catches must not leave this capture installed.
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    let lines = CAPTURE.replace(outer).unwrap_or_default();
    if let Err(payload) = ran {
        std::panic::resume_unwind(payload);
    }
    lines
}

/// Main.main up to the server start: arguments, server.properties (stored
/// back at once), eula.txt. False when the process should stop here.
pub(super) fn preflight(options: &mut Options) -> Result<bool> {
    let args = options.dedicated.clone().unwrap_or_default();
    let mut universe = PathBuf::from(".");
    let mut world = None;
    let mut port = None;
    let mut init_settings = false;
    let mut allow_missing_mods = false;
    let mut safe_mode = false;
    let mut bonus_chest = false;
    let (mut force, mut erase_cache, mut recreate_region_files) = (false, false, false);
    for argument in crate::entry::dedicated_arguments::parse(&args) {
        let (name, value) = argument?;
        match name {
            "nogui" | "demo" | "jfrProfile" | "game-tests" => {}
            "forceUpgrade" => force = true,
            "eraseCache" => erase_cache = true,
            "recreateRegionFiles" => recreate_region_files = true,
            "initSettings" => init_settings = true,
            "safeMode" => safe_mode = true,
            "bonusChest" => bonus_chest = true,
            name if name == horizon_client::save::level_mods::ALLOW_FLAG => {
                allow_missing_mods = true
            }
            "help" => {
                let allow = missing_mods::in_english(|| {
                    horizon_client::lang::get("horizon.missing_mods.server.help")
                });
                eprintln!(
                    "Option                Description\n------                -----------\n--allowMissingMods    {allow}\n--help\n--game-tests          Enables test-only mod content (or HORIZON_GAME_TESTS=1/true)\n--initSettings        Initializes 'server.properties' and 'eula.txt', then quits\n--nogui\n--port <Integer>      (default: -1)\n--safeMode            Loads level with vanilla datapack only\n--universe <String>   (default: .)\n--world <String>"
                );
                return Ok(false);
            }
            "universe" => universe = PathBuf::from(value.expect("parsed operand")),
            "world" => world = Some(value.expect("parsed operand").to_owned()),
            "port" => {
                let v: i32 = value.expect("parsed operand").parse()?;
                port = u16::try_from(v).ok();
            }
            "serverId" | "pidFile" => {
                let value = value.expect("parsed operand");
                if name == "pidFile" {
                    std::fs::write(value, std::process::id().to_string())?;
                }
            }
            _ => return Err(format!("{name} is not a recognized option").into()),
        }
    }
    let started = Instant::now();
    let settings = PathBuf::from("server.properties");
    let props = ServerProperties::from_file(&settings, &mut SystemEntropy::default())?;
    horizon_world::region::set_sync_chunk_writes(props.sync_chunk_writes);
    for w in &props.warnings {
        log("WARN", w);
    }
    // A dedicated server's tree: /op, /ban, /whitelist... (single player's
    // server thread is an integrated one and never gets here).
    horizon_client::command::vanilla::set_dedicated_commands(true);
    horizon_client::command::vanilla::set_supervised_commands(supervised());
    // Horizon's own commands are the owner's choice, off as on vanilla.
    if props
        .raw
        .get(horizon_client::command::vanilla::PREGEN_PROPERTY)
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
    {
        horizon_client::command::vanilla::set_horizon_commands(true);
    }
    props.store(&settings)?;
    // `RegionFileVersion.configure`: the compression every region file this
    // server writes uses, from `region-file-compression`. An unknown name is
    // logged with the ones there are, and the default (deflate) stays.
    if !horizon_world::compression::Compression::configure(&props.region_file_compression) {
        log(
            "ERROR",
            &format!(
                "Invalid `region-file-compression` value `{}` in server.properties. Please use one of: {}",
                props.region_file_compression,
                horizon_world::compression::REGION_FILE_NAMES.join(",")
            ),
        );
    }
    let eula_file = PathBuf::from("eula.txt");
    let agreed = match eula::agreed(&eula_file) {
        Ok(a) => a,
        Err(w) => {
            log("WARN", &w);
            false
        }
    };
    if init_settings {
        let abs = |p: &PathBuf| std::env::current_dir().map_or(p.clone(), |d| d.join(p));
        log(
            "INFO",
            &format!(
                "Initialized '{}' and '{}'",
                abs(&settings).display(),
                abs(&eula_file).display()
            ),
        );
        return Ok(false);
    }
    if !agreed {
        log(
            "INFO",
            "You need to agree to the EULA in order to run the server. Go to eula.txt for more info.",
        );
        return Ok(false);
    }
    let level_name = world.unwrap_or_else(|| props.level_name.clone());
    let force_upgrade = ForceUpgrade::requested(force, erase_cache, recreate_region_files);
    SETUP
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap()
        .replace(Setup {
            props,
            universe,
            level_name,
            port,
            started,
            allow_missing_mods,
            safe_mode,
            bonus_chest,
            kept_pages: force_upgrade
                .is_none()
                .then(horizon_threads::keep_free_pages),
            force_upgrade,
        });
    Ok(true)
}

/// The event a change of a list is (`operators_added`, `bans_removed`...), and the entry it is about.
fn listed<E>(list: &str, change: Change<E>) -> (String, E) {
    match change {
        Change::Added(e) => (format!("{list}_added"), e),
        Change::Removed(e) => (format!("{list}_removed"), e),
    }
}

/// What a ban says besides who it is for: the reason and the source, and when it ends (milliseconds, or none).
fn ban_fields<T>(ban: &BanEntry<T>) -> serde_json::Value {
    serde_json::json!({ "reason": ban.reason, "source": ban.source, "expires": ban.expires })
}

/// The operator, whitelist and ban lists (DedicatedPlayerList), shared with
/// the connection threads that check logins, and the server's own switches
/// that an operator's command changes.
pub(super) struct Lists {
    pub ops: OpList,
    pub white: WhiteList,
    pub bans: BanList,
    pub ip_bans: IpBanList,
    pub use_whitelist: bool,
    pub enforce_whitelist: bool,
    /// `op-permission-level`: what `/op` grants (operatorUserPermissions).
    pub op_level: i32,
    /// `MinecraftServer.playerIdleTimeout`: the minutes of idleness after
    /// which a player is kicked, `player-idle-timeout` at the start and
    /// `/setidletimeout` after it.
    pub player_idle_timeout: i32,
    /// `/stop` (MinecraftServer.halt): the server loop ends after this tick.
    pub stop: bool,
    /// `MinecraftServer.isAutoSave`: all of Horizon's server levels share this save flag.
    pub autosave: bool,
    /// UUID prefixes (lower case, with dashes) that pass the whitelist: `whitelist-bypass.txt`.
    pub whitelist_bypass: Vec<String>,
}

/// The lines of `whitelist-bypass.txt`: one UUID prefix each, e.g. `00000000-0000-0000-0009-` for Floodgate's
/// Bedrock players. `#` starts a comment. A prefix has to be a dashed UUID start of at least 8 characters, so
/// a typo can't open the whitelist to everybody.
fn parse_whitelist_bypass(text: &str) -> std::result::Result<Vec<String>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line
            .split('#')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if line.is_empty() {
            continue;
        }
        if line.len() < 8
            || line.len() > 36
            || !line.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        {
            return Err(format!(
                "whitelist-bypass.txt line {}: {line:?} is not a UUID prefix",
                n + 1
            ));
        }
        out.push(line);
    }
    Ok(out)
}
impl Lists {
    /// `BanPlayerCommands.banPlayers` for one player, banned by `source` (`getTextName`): whether they
    /// are banned now. One banned already (`isBanned`) is left as they are, their first reason kept.
    pub(in crate::game) fn ban(
        &mut self,
        user: &NameAndId,
        source: &str,
        reason: Option<String>,
    ) -> bool {
        !self.bans.contains(user)
            && self.bans.add(BanEntry::new(
                user.clone(),
                Some(source.to_owned()),
                None,
                reason,
            ))
    }

    /// The console's `/ban-ip` (`BanIpCommands.banIp`): whether the address is banned now. One banned
    /// already (`isBanned`) is left as it is.
    fn ban_ip(&mut self, ip: &str, reason: Option<String>) -> bool {
        let ip = ip.to_owned();
        !self.ip_bans.contains(&ip)
            && self
                .ip_bans
                .add(BanEntry::new(ip, Some("Server".into()), None, reason))
    }

    fn load() -> Result<Self> {
        let mut l = Self {
            ops: OpList::new("ops.json"),
            white: WhiteList::new("whitelist.json"),
            bans: BanList::new("banned-players.json"),
            ip_bans: IpBanList::new("banned-ips.json"),
            use_whitelist: false,
            enforce_whitelist: false,
            op_level: 4,
            player_idle_timeout: 0,
            stop: false,
            autosave: true,
            whitelist_bypass: Vec::new(),
        };
        // Horizon only: players from a proxy's Bedrock bridge (Floodgate) are never on whitelist.json.
        if let Ok(text) = std::fs::read_to_string("whitelist-bypass.txt") {
            match parse_whitelist_bypass(&text) {
                Ok(prefixes) => {
                    log(
                        "INFO",
                        &format!(
                            "whitelist-bypass.txt: {} UUID prefix(es) skip the whitelist",
                            prefixes.len()
                        ),
                    );
                    l.whitelist_bypass = prefixes;
                }
                Err(e) => log("ERROR", &format!("{e}; the file is ignored")),
            }
        }
        // Each list tells the event stream what changes in it, as vanilla's tell their `NotificationService`.
        l.ops.watch(|change| {
            let (kind, e) = listed("operators", change);
            events::record(
                &kind,
                &e.user.name,
                e.user.id,
                serde_json::json!({ "level": e.level, "bypassesPlayerLimit": e.bypasses_player_limit }),
            );
        });
        l.white.watch(|change| {
            let (kind, e) = listed("allowlist", change);
            events::record(&kind, &e.user.name, e.user.id, serde_json::json!({}));
        });
        l.bans.watch(|change| {
            let added = matches!(change, Change::Added(_));
            let (kind, e) = listed("bans", change);
            events::record(&kind, &e.user.name, e.user.id, ban_fields(&e));
            crate::game::native_ban_changes::queue(
                mod_api::BanListKind::Players,
                added,
                crate::game::native_server_bans::player_record(&e),
            );
        });
        l.ip_bans.watch(|change| {
            let added = matches!(change, Change::Added(_));
            let (kind, e) = listed("ip_bans", change);
            let mut fields = ban_fields(&e);
            fields["ip"] = e.user.clone().into();
            events::record_server(&kind, fields);
            crate::game::native_ban_changes::queue(
                mod_api::BanListKind::Ips,
                added,
                crate::game::native_server_bans::ip_record(&e),
            );
        });
        horizon_server_files::user_lists::load_dedicated_lists(
            &mut l.bans,
            &mut l.ip_bans,
            &mut l.ops,
            &mut l.white,
            |message| log("WARN", message),
        )?;
        Ok(l)
    }
    /// PlayerList.isWhiteListed.
    fn whitelisted(&self, user: &NameAndId) -> bool {
        !self.use_whitelist
            || self.ops.contains(user)
            || self.white.contains(user)
            || self.bypasses_whitelist(user.id)
    }
    /// Whether `user` counts as listed for the enforce-whitelist kick: on the
    /// whitelist file, or admitted through a bypass prefix (the same exception
    /// login makes in `whitelisted`). Operators are not spared here, as vanilla.
    fn listed_for_kick(&self, user: &NameAndId) -> bool {
        self.white.contains(user) || self.bypasses_whitelist(user.id)
    }
    fn bypasses_whitelist(&self, id: u128) -> bool {
        let id = horizon_protocol::crypto::uuid_string(id);
        self.whitelist_bypass
            .iter()
            .any(|p| id.starts_with(p.as_str()))
    }
    /// PlayerList.canPlayerLogin before the player count.
    #[cfg(test)]
    pub(crate) fn can_login(
        &mut self,
        address: std::net::SocketAddr,
        user: &NameAndId,
    ) -> Option<Tag> {
        self.login_refusal(address, user).map(|(text, _)| text)
    }

    /// PlayerList.canPlayerLogin before the player count: vanilla's text, and the ban when a ban
    /// refused the login (`player_login_refused` may change its text).
    fn login_refusal(
        &mut self,
        address: std::net::SocketAddr,
        user: &NameAndId,
    ) -> Option<(Tag, Option<ban_screen::Ban>)> {
        if self.bans.contains(user)
            && let Some(ban) = self.bans.get(user).cloned()
        {
            return Some((ban_message(&ban), Some(ban_screen::Ban::Player(ban))));
        }
        if !self.whitelisted(user) {
            return Some((
                translatable("multiplayer.disconnect.not_whitelisted", &[]),
                None,
            ));
        }
        if let Some(ban) = ip_ban(&mut self.ip_bans, address.ip()) {
            let mut reason = translatable_tag(
                "multiplayer.disconnect.banned_ip.reason",
                vec![ban_reason(&ban.reason)],
            );
            if let Some(expires) = ban.expires {
                append(
                    &mut reason,
                    translatable_tag(
                        "multiplayer.disconnect.banned_ip.expiration",
                        vec![Tag::String(JavaString::from(
                            format_ban_date(expires).as_str(),
                        ))],
                    ),
                );
            }
            return Some((reason, Some(ban_screen::Ban::Ip(ban))));
        }
        None
    }
}

/// The `banned-ips.json` keys that ban `ip`: its own text and other spellings of the same address, as
/// a file written by vanilla has them (Java writes `::1` as `0:0:0:0:0:0:0:1`) or an IPv4 address in
/// its `::ffff:` form. Keys that are not addresses never match.
pub(super) fn ip_ban_keys<'a>(
    keys: impl IntoIterator<Item = &'a str>,
    ip: std::net::IpAddr,
) -> impl Iterator<Item = &'a str> {
    let ip = ip.to_canonical();
    keys.into_iter().filter(move |key| {
        key.parse::<std::net::IpAddr>()
            .is_ok_and(|k| k.to_canonical() == ip)
    })
}

/// The ban in force on `ip`, whichever spelling its entry has: of several, the longest (one for
/// good first). `get` drops the ended ones on the way, so one of them never hides another.
pub(super) fn ip_ban(ip_bans: &mut IpBanList, ip: std::net::IpAddr) -> Option<BanEntry<String>> {
    let keys: Vec<String> = {
        let entries = ip_bans.entries();
        ip_ban_keys(entries.iter().map(|e| e.user.as_str()), ip)
            .map(str::to_owned)
            .collect()
    };
    keys.iter()
        .filter_map(|key| ip_bans.get(key).cloned())
        .max_by_key(|ban| (ban.expires.is_none(), ban.expires))
}

/// server.properties' line for `server.toml`'s `max_view_distance` (horizon-server writes it).
const FAR_PROPERTY: &str = "horizon-max-view-distance";
/// A tick slower than this, in milliseconds, enters the slow ring (five ticks' worth, a stall players feel) unless `HORIZON_SPIKES` names another.
pub(super) const SLOW_TICK_MS: f32 = 250.0;
/// `MinecraftServer.OVERLOADED_WARNING_INTERVAL_NANOS` plus 100 ticks: the
/// "Can't keep up!" warning comes at most this often.
const OVERLOAD_WARNING_INTERVAL: Duration = Duration::from_secs(15);
/// server.properties' line for `server.toml`'s `admin_feedback_to_ops` (horizon-server writes it).
const ADMIN_FEEDBACK_PROPERTY: &str = "horizon-admin-feedback-to-ops";
/// Optional 64-bit salt mixed into placed-feature decoration seeding (`0` / unset = vanilla).
const FEATURE_SEED_SALT_PROPERTY: &str = "horizon-feature-seed-salt";
const STRUCTURE_SEED_SALT_PROPERTY: &str = "horizon-structure-seed-salt";

fn parse_feature_seed_salt(raw: Option<&str>) -> std::result::Result<i64, &'static str> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(0);
    };
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16)
            .map(|v| v as i64)
            .map_err(|_| "invalid hex 64-bit integer");
    }
    text.parse::<i64>()
        .or_else(|_| text.parse::<u64>().map(|v| v as i64))
        .map_err(|_| "invalid 64-bit integer")
}

/// The saved stems use qualified registry ids, like `LevelStem.CODEC`'s output.
fn preset_dimensions(json: &str) -> Result<Tag> {
    use horizon_core::identifier::parse_or_keep;
    use serde_json::Value;

    let mut preset: Value = serde_json::from_str(json)?;
    let Some(stems) = preset.get_mut("dimensions").and_then(Value::as_object_mut) else {
        return Err("missing world preset dimensions".into());
    };
    let qualify = |value: Option<&mut Value>| {
        if let Some(Value::String(id)) = value
            && (!id.contains(':') || id.starts_with(':'))
        {
            *id = parse_or_keep(id);
        }
    };
    let dimensions = std::mem::take(stems)
        .into_iter()
        .map(|(id, mut stem)| {
            qualify(stem.get_mut("type"));
            if let Some(generator) = stem.get_mut("generator") {
                qualify(generator.get_mut("type"));
                if let Some(biome_source) = generator.get_mut("biome_source") {
                    qualify(biome_source.get_mut("type"));
                    qualify(biome_source.get_mut("preset"));
                    if let Some(preset) = biome_source
                        .get_mut("preset")
                        .and_then(Value::as_object_mut)
                    {
                        qualify(preset.get_mut("preset"));
                    }
                    qualify(biome_source.get_mut("biome"));
                    if let Some(Value::Array(biomes)) = biome_source.get_mut("biomes") {
                        for biome in biomes {
                            match biome {
                                Value::Object(entry) => qualify(entry.get_mut("biome")),
                                entry => qualify(Some(entry)),
                            }
                        }
                    }
                }
                match generator.get_mut("settings") {
                    Some(settings @ Value::String(_)) => qualify(Some(settings)),
                    Some(Value::Object(settings)) => {
                        qualify(settings.get_mut("biome"));
                        if let Some(Value::Array(layers)) = settings.get_mut("layers") {
                            for layer in layers {
                                qualify(layer.get_mut("block"));
                            }
                        }
                        match settings.get_mut("structure_overrides") {
                            Some(Value::Array(overrides)) => {
                                for entry in overrides {
                                    qualify(Some(entry));
                                }
                            }
                            Some(Value::String(id)) => {
                                if let Some(tag) = id.strip_prefix('#') {
                                    if !tag.contains(':') || tag.starts_with(':') {
                                        *id = format!("#{}", parse_or_keep(tag));
                                    }
                                } else if !id.contains(':') || id.starts_with(':') {
                                    *id = parse_or_keep(id);
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            let id = if id.contains(':') && !id.starts_with(':') {
                id
            } else {
                parse_or_keep(&id)
            };
            (
                id.as_str().into(),
                horizon_client::save::preset_stem_tag(
                    &stem,
                    horizon_client::scoreboard::json_to_tag,
                ),
            )
        })
        .collect();
    Ok(Tag::Compound(dimensions))
}

#[cfg(test)]
mod preset_dimensions_tests {
    use super::preset_dimensions;
    use horizon_core::nbt::Tag;

    fn at<'a>(tag: &'a Tag, path: &[&str]) -> Option<&'a Tag> {
        path.iter().try_fold(tag, |tag, key| tag.get(key))
    }

    fn first(tag: &Tag) -> Option<&Tag> {
        match tag {
            Tag::List(entries) => entries.first(),
            _ => None,
        }
    }

    #[test]
    fn a_dedicated_presets_null_survives_reopen_but_an_editor_can_replace_it() {
        use horizon_client::save;
        let dimensions = preset_dimensions(
            r#"{"dimensions":{"overworld":{
            "type":"overworld","generator":{"type":"test:floor","config":null,"label":""}
        }}}"#,
        )
        .unwrap();
        let world = tempfile::tempdir().unwrap();
        save::write_world_gen_settings_with(
            world.path(),
            42,
            Default::default(),
            None,
            None,
            Some(dimensions),
        )
        .unwrap();
        let (_, mut dimensions) = save::read_saved_preset(world.path()).unwrap();
        let stem = dimensions.get_mut("minecraft:overworld").unwrap();
        assert_eq!(
            save::saved_stem_json(stem)["generator"],
            serde_json::json!({
                "type": "test:floor", "config": null, "label": ""
            })
        );
        *stem
            .get_mut("generator")
            .unwrap()
            .get_mut("config")
            .unwrap() = Tag::Int(17);
        assert_eq!(save::saved_stem_json(stem)["generator"]["config"], 17);
    }

    /// Shorthand ids `Identifier.CODEC` accepts in a preset (a bare path is
    /// `minecraft:`'s) come out of `LevelStem.CODEC` qualified, in the
    /// biome source as much as in the flat settings.
    #[test]
    fn shorthand_biome_source_and_structure_ids_are_qualified() {
        let dimensions = preset_dimensions(
            r##"{"dimensions":{
                "minecraft:overworld":{"type":"level_stem","generator":{"type":"noise","settings":"overworld","biome_source":{"type":"multi_noise","preset":"nether"}}},
                "minecraft:the_nether":{"type":"level_stem","generator":{"type":"noise","settings":"nether","biome_source":{"type":"fixed","biome":"basalt_deltas"}}},
                "custom:inline":{"type":"level_stem","generator":{"type":"noise","settings":"overworld","biome_source":{"type":"multi_noise","biomes":[{"parameters":{},"biome":"plains"}]}}},
                "custom:checker":{"type":"level_stem","generator":{"type":"noise","settings":"overworld","biome_source":{"type":"checkerboard","biomes":["desert"]}}},
                "flat":{"type":"level_stem","generator":{"type":"flat","settings":{"biome":"plains","layers":[{"block":"stone","height":1}],"structure_overrides":["villages"]}}},
                "flat_single":{"type":"level_stem","generator":{"type":"flat","settings":{"biome":"plains","layers":[{"block":"stone","height":1}],"structure_overrides":"villages"}}},
                "flat_tag":{"type":"level_stem","generator":{"type":"flat","settings":{"biome":"plains","layers":[{"block":"stone","height":1}],"structure_overrides":"#villages"}}}
            }}"##,
        )
        .unwrap();
        let text = |stem: &str, path: &[&str]| {
            at(&dimensions, &[stem, "generator"])
                .and_then(|generator| at(generator, path))
                .cloned()
        };
        let id = |name: &str| Some(Tag::String(format!("minecraft:{name}").as_str().into()));
        assert_eq!(
            text("minecraft:overworld", &["biome_source", "type"]),
            id("multi_noise")
        );
        assert_eq!(
            text("minecraft:overworld", &["biome_source", "preset"]),
            id("nether")
        );
        assert_eq!(
            text("minecraft:the_nether", &["biome_source", "biome"]),
            id("basalt_deltas")
        );
        let inline_path = ["custom:inline", "generator", "biome_source", "biomes"];
        let inline = at(&dimensions, &inline_path)
            .and_then(first)
            .and_then(|entry| entry.get("biome"))
            .cloned();
        assert_eq!(inline, id("plains"));
        let checker_path = ["custom:checker", "generator", "biome_source", "biomes"];
        let checker = at(&dimensions, &checker_path).and_then(first).cloned();
        assert_eq!(checker, id("desert"));
        assert_eq!(text("minecraft:flat", &["settings", "biome"]), id("plains"));
        let flat = ["minecraft:flat", "generator", "settings"];
        let flat_settings = at(&dimensions, &flat);
        let layers = flat_settings
            .and_then(|settings| settings.get("layers"))
            .and_then(first)
            .and_then(|layer| layer.get("block"))
            .cloned();
        assert_eq!(layers, id("stone"));
        let overrides = flat_settings
            .and_then(|settings| settings.get("structure_overrides"))
            .and_then(first)
            .cloned();
        assert_eq!(overrides, id("villages"));
        assert_eq!(
            text(
                "minecraft:flat_single",
                &["settings", "structure_overrides"]
            ),
            id("villages")
        );
        assert_eq!(
            text("minecraft:flat_tag", &["settings", "structure_overrides"]),
            Some(Tag::String("#minecraft:villages".into()))
        );
    }

    #[test]
    fn higher_pack_filter_hides_lower_world_preset() {
        let dir =
            std::env::temp_dir().join(format!("hz-dedicated-preset-filter-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let write = |pack: &str, rel: &str, text: &str| {
            let path = dir.join("datapacks").join(pack).join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("a", "pack.mcmeta", r#"{"pack":{"description":"a"}}"#);
        write(
            "a",
            "data/fixture/worldgen/world_preset/terraces.json",
            r#"{"dimensions":{}}"#,
        );
        write(
            "b",
            "pack.mcmeta",
            r#"{"pack":{"description":"b"},"filter":{"block":[{"namespace":"fixture","path":"worldgen/world_preset/terraces\\.json"}]}}"#,
        );
        let packs = horizon_client::datapack::discover(&dir);
        let selection = vec!["vanilla".into(), "file/a".into(), "file/b".into()];
        let mut bundled = std::collections::BTreeMap::from([(
            "minecraft:normal".to_owned(),
            r#"{"dimensions":{}}"#.to_owned(),
        )]);
        let overrides = super::load_world_presets(&selection, &packs, &mut bundled).unwrap();
        let (preset, _, fallback) = overrides
            .resolve_world_preset(&bundled, "fixture:terraces")
            .unwrap();
        assert_eq!(preset, "minecraft:normal");
        assert!(fallback);
        // A content mod's preset is below the pack even when the pack is below vanilla.
        bundled.insert("fixture:terraces".into(), r#"{"dimensions":{}}"#.into());
        let selection = vec!["file/b".into(), "vanilla".into()];
        super::load_world_presets(&selection, &packs, &mut bundled).unwrap();
        assert_eq!(bundled.keys().collect::<Vec<_>>(), ["minecraft:normal"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_mode_initial_packs_skips_non_vanilla_presets_and_features() {
        let dir = std::env::temp_dir().join(format!(
            "hz-dedicated-preset-safe-mode-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let write = |pack: &str, rel: &str, text: &str| {
            let path = dir.join("datapacks").join(pack).join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "fixture",
            "pack.mcmeta",
            r#"{"pack":{"description":"fixture"},"features":{"enabled":["minecraft:trade_rebalance"]}}"#,
        );
        write(
            "fixture",
            "data/fixture/worldgen/world_preset/terraces.json",
            r#"{"dimensions":{}}"#,
        );
        let packs = horizon_client::datapack::discover(&dir);
        let selection =
            super::initial_dedicated_packs(&dir, &packs, &["vanilla".into()], &[], true);
        assert_eq!(selection.enabled, ["vanilla"]);
        assert_eq!(selection.disabled, ["file/fixture"]);
        assert_eq!(selection.features, ["minecraft:vanilla"]);
        let mut bundled = std::collections::BTreeMap::from([(
            "minecraft:normal".to_owned(),
            r#"{"dimensions":{}}"#.to_owned(),
        )]);
        let overrides =
            super::load_world_presets(&selection.enabled, &packs, &mut bundled).unwrap();
        let (preset, _, fallback) = overrides
            .resolve_world_preset(&bundled, "fixture:terraces")
            .unwrap();
        assert_eq!(preset, "minecraft:normal");
        assert!(fallback);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn initial_dedicated_packs(
    dir: &std::path::Path,
    packs: &[horizon_client::datapack::DataPack],
    enabled: &[String],
    disabled: &[String],
    safe_mode: bool,
) -> horizon_client::datapack::InitialPackSelection {
    use horizon_client::datapack;

    if safe_mode {
        let all_disabled: Vec<String> = packs.iter().map(|p| p.id.clone()).collect();
        datapack::initial_pack_selection(None, packs, &[], &all_disabled)
    } else {
        datapack::initial_pack_selection(
            datapack::legacy_selection(dir).as_ref(),
            packs,
            enabled,
            disabled,
        )
    }
}

fn load_world_presets(
    selection: &[String],
    packs: &[horizon_client::datapack::DataPack],
    bundled: &mut std::collections::BTreeMap<String, String>,
) -> Result<horizon_world::worldgen::overrides::WorldgenOverrides> {
    use horizon_world::worldgen::overrides::{PackFile, WORLD_PRESET_FOLDER, WorldgenOverrides};

    let mut overrides = WorldgenOverrides::default();
    let mut seen_vanilla = false;
    for id in selection {
        if id == "vanilla" {
            seen_vanilla = true;
            continue;
        }
        let Some(pack) = packs.iter().find(|p| &p.id == id) else {
            continue;
        };
        if let Some(filter) = pack.filter() {
            overrides.hide_lower(&filter);
            // Content mods' presets sit below every world pack, those under vanilla too.
            bundled.retain(|preset_id, _| {
                (!seen_vanilla && preset_id.starts_with("minecraft:"))
                    || !filter.hides_resource(WORLD_PRESET_FOLDER, preset_id, ".json")
            });
        }
        for file in pack.list_folder(WORLD_PRESET_FOLDER) {
            if overrides.add_file(&pack.id, &file, || {
                String::from_utf8(pack.read(&file)?).ok()
            }) == PackFile::Unreadable
            {
                return Err(format!("{}: {file}: unreadable world preset", pack.id).into());
            }
        }
    }
    Ok(overrides)
}

impl Game<'_> {
    /// `DedicatedServerProperties.createDimensions`: resolve `level-type`
    /// against the new world's selected registry, and save the stems before
    /// the world opens so streaming reads them. `Main.createNewWorldData`:
    /// `--bonusChest` sets the world's `bonus_chest`
    /// (`WorldOptions.withBonusChest`), hardcore or not.
    fn write_world_gen(
        &self,
        dir: &std::path::Path,
        props: &ServerProperties,
        bonus_chest: bool,
        safe_mode: bool,
    ) -> Result<horizon_client::datapack::InitialPackSelection> {
        use horizon_client::datapack;
        use horizon_world::worldgen::overrides::WORLD_PRESETS;

        let packs = super::pack_finders::data_repository(
            dir,
            &self.options.resources,
            &self.pack.additional_data,
        );
        let selection = initial_dedicated_packs(
            dir,
            &packs,
            &props.initial_enabled_packs,
            &props.initial_disabled_packs,
            safe_mode,
        );
        let mut bundled = if selection.enabled.iter().any(|id| id == "vanilla") {
            let path = self
                .options
                .resources
                .join("worldgen")
                .join(format!("{WORLD_PRESETS}.json"));
            let bytes = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
            serde_json::from_slice(&bytes).map_err(|err| format!("{}: {err}", path.display()))?
        } else {
            Default::default()
        };
        // Read only the preset registry here; world opening loads the other
        // registries, including the noise settings the saved stems refer to.
        let overrides = load_world_presets(&selection.enabled, &packs, &mut bundled)?;
        let level_type = &props.level_type;
        let (preset, json, fallback) = overrides
            .resolve_world_preset(&bundled, level_type)
            .ok_or("Invalid datapack contents: can't find default preset")?;
        if fallback {
            log_from(
                "Worker-Main-1",
                "WARN",
                &format!("Failed to parse level-type {level_type}, defaulting to {preset}"),
            );
        }
        let mut dimensions = preset_dimensions(json)
            .map_err(|err| format!("Invalid world preset {preset}: {err}"))?;
        if preset == "minecraft:flat" {
            let biomes = world_biomes!(self);
            let (settings, errors) = horizon_client::flatgen::settings_from_json(
                &props.generator_settings,
                |b| self.pack.assets.registry.default_state(b).is_some(),
                |b| biomes.get(biomes.id(b)).name == b,
            );
            for e in errors {
                log_from("Worker-Main-1", "ERROR", &e);
            }
            if let Some(settings) = settings
                && let Some(Tag::Compound(overworld)) = dimensions.get_mut("minecraft:overworld")
            {
                overworld.insert(
                    "generator".into(),
                    Tag::compound([
                        ("type", Tag::String("minecraft:flat".into())),
                        ("settings", settings),
                    ]),
                );
            }
        }
        let options = horizon_client::save::WorldGen {
            structures: props.generate_structures,
            bonus_chest,
            ..horizon_client::save::WorldGen::default()
        };
        // A pack's or a mod's preset is remembered by name, as the create world screen does:
        // `register_preset_spawn_center` finds the world by it.
        let named = !preset.starts_with("minecraft:");
        horizon_client::save::write_world_gen_settings_for_preset(
            dir,
            props.seed,
            options,
            None,
            None,
            Some(dimensions),
            named.then_some(preset),
        )?;
        if !safe_mode {
            datapack::write_selection(dir, &selection.enabled, &selection.disabled)?;
        }
        Ok(selection)
    }
}

#[cfg(test)]
mod new_world_preset_tests {
    use crate::game::native_machines::tests::server_game;

    /// The preset a new dedicated world is saved with, for a pack preset and for a vanilla one.
    fn saved(level_type: &str) -> Option<String> {
        let root = std::env::temp_dir().join(format!(
            "hz-dedicated-preset-name-{}-{}",
            std::process::id(),
            level_type.replace(':', "-")
        ));
        let _ = std::fs::remove_dir_all(&root);
        let write = |rel: &str, text: &str| {
            let path = root.join("datapacks/fixture").join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "pack.mcmeta",
            r#"{"pack":{"description":"fixture","min_format":107,"max_format":107}}"#,
        );
        write(
            "data/fixture/worldgen/world_preset/islands.json",
            r#"{"dimensions":{"minecraft:overworld":{"type":"minecraft:overworld","generator":{"type":"minecraft:noise","settings":"minecraft:overworld","biome_source":{"type":"minecraft:fixed","biome":"minecraft:plains"}}}}}"#,
        );
        let mut resources = None;
        let game = server_game(&mut resources);
        let file = root.join("server.properties");
        std::fs::write(&file, format!("level-type={level_type}\n")).unwrap();
        let props = super::ServerProperties::from_file(&file, &mut super::SystemEntropy::default())
            .unwrap();
        game.write_world_gen(&root, &props, false, false).unwrap();
        let (preset, _) = horizon_client::save::read_saved_preset(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        preset
    }

    #[test]
    #[ignore = "daily"]
    fn a_new_dedicated_world_remembers_a_packs_preset_by_name() {
        assert_eq!(saved("fixture:islands").as_deref(), Some("fixture:islands"));
        assert_eq!(saved("minecraft:normal"), None);
    }
}

/// What a banned player is told: `multiplayer.disconnect.banned.reason` and, for a ban that ends,
/// `multiplayer.disconnect.banned.expiration` (PlayerList.canPlayerLogin).
pub(super) fn ban_message(ban: &BanEntry<NameAndId>) -> Tag {
    let mut reason = translatable_tag(
        "multiplayer.disconnect.banned.reason",
        vec![ban_reason(&ban.reason)],
    );
    if let Some(expires) = ban.expires {
        append(
            &mut reason,
            translatable_tag(
                "multiplayer.disconnect.banned.expiration",
                vec![Tag::String(JavaString::from(
                    format_ban_date(expires).as_str(),
                ))],
            ),
        );
    }
    reason
}
/// BanListEntry.getReasonMessage.
fn ban_reason(reason: &Option<String>) -> Tag {
    match reason {
        Some(r) => Tag::String(JavaString::from(r.as_str())),
        None => translatable("multiplayer.disconnect.banned.reason.default", &[]),
    }
}
fn translatable_tag(key: &str, args: Vec<Tag>) -> Tag {
    Tag::compound([
        ("translate", Tag::String(JavaString::from(key))),
        ("with", Tag::List(args)),
    ])
}
/// MutableComponent.append.
fn append(to: &mut Tag, sibling: Tag) {
    if let Tag::Compound(map) = to {
        let extra = map
            .entry(JavaString::from("extra"))
            .or_insert_with(|| Tag::List(Vec::new()));
        if let Tag::List(items) = extra {
            items.push(sibling);
        }
    }
}

/// What the server loop keeps between ticks.
pub(in crate::game) struct ServerState {
    lists: Arc<Mutex<Lists>>,
    console: mpsc::Receiver<String>,
    empty_ticks: i32,
    /// Since when nobody is on, and how many of [`GIVE_BACK_AFTER`]'s passes ran since
    /// ([`Game::give_memory_back_when_empty`]).
    empty_since: Option<Instant>,
    given_back: usize,
    /// When the threads last gave back their free memory while players were on
    /// ([`RELEASE_WHILE_BUSY`]).
    released_at: Instant,
    /// The mutable `DedicatedServer.pauseWhenEmptySeconds` setting.
    pause_when_empty_seconds: i32,
    /// When the last passes of the loop ended, for the tick rate horizon-server shows.
    ticks: std::collections::VecDeque<Instant>,
    paused: bool,
    /// `broadcast-console-to-ops`.
    broadcast_console: bool,
    /// `broadcast-rcon-to-ops` (`MinecraftServer.shouldRconBroadcast`).
    broadcast_rcon: bool,
    /// `op-permission-level`: what `/op` grants (operatorUserPermissions).
    op_level: i32,
    /// `horizon-report`: the ticks being recorded.
    report: Option<report::Recording>,
    /// When the running capture takes its next memory snapshot, and how many it has taken.
    memory_due: Option<(f64, u32)>,
    /// The always-on health history and slow ring, and the `.hzperf` a report writes from them.
    perf: horizon_client::server_perf::ServerPerf,
    /// The perf clock's zero: the tick loop's start.
    perf_epoch: Instant,
    /// The Horizon switches a capture records.
    horizon: horizon_perf_format::v1::HorizonOptions,
    /// View and simulation distance, and the player limit, for the report.
    view: (u32, u32),
    max_players: usize,
    /// `network-compression-threshold`, for the capture's settings.
    compression: i32,
    /// Opt-in server-side virtual operator (`server.toml [virtual_operator]`).
    virtual_operator: virtual_op::VirtualOperatorSettings,
    /// The mutable `gamemode` server property (`DedicatedServer.gameMode`).
    game_mode: i32,
    /// The mutable `force-gamemode` server property (`DedicatedServer.forceGameMode`).
    force_game_mode: bool,
}

/// The dedicated server's emergency save: `MinecraftServer.runServer`'s
/// finally, reached from the panic hook instead of the tick loop's own stop.
///
/// A panic on a worker thread ends the process (`crash::install`), and a
/// process that ends does not save. The hook (`run_dedicated`) therefore asks
/// the tick loop to stop вЂ” `stop_now` reads [`Self::stop`] вЂ” and waits, bounded,
/// for the ordinary teardown to save players and worlds
/// (`stop_dedicated` в†’ `finish_server_save`), as single player's server does
/// (`world/integrated.rs`).
#[derive(Default)]
pub(super) struct EmergencyStop {
    /// The server thread, known once `run_dedicated` starts.
    server: OnceLock<std::thread::ThreadId>,
    /// The crashing thread asked the tick loop to stop. Shared with the
    /// streaming waits so a worker panic interrupts them before teardown.
    stop: Arc<AtomicBool>,
    /// The run ended, its last save included: what the hook waits for.
    finished: AtomicBool,
}

impl EmergencyStop {
    fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Run on the crashing worker, inside the panic hook: ask the server to
    /// stop and wait for its teardown, at most `timeout`. Returns whether the
    /// run finished; false when the wait timed out.
    fn request_and_wait(&self, timeout: Duration) -> bool {
        // A panic on the server thread itself unwinds through the tick loop's
        // own handler, which saves (`server_lifecycle`); waiting here would
        // wait for this very thread.
        if self.server.get() == Some(&std::thread::current().id())
            || self.finished.load(Ordering::Acquire)
        {
            return true;
        }
        log::warn!("Horizon: saving the world before the crash");
        self.stop.store(true, Ordering::Relaxed);
        let started = Instant::now();
        while !self.finished.load(Ordering::Acquire) {
            let Some(left) = timeout.checked_sub(started.elapsed()) else {
                log::warn!(
                    "Horizon: the world did not save within {} s",
                    timeout.as_secs()
                );
                return false;
            };
            std::thread::sleep(left.min(Duration::from_millis(10)));
        }
        true
    }
}

/// Marks the run finished however it ends, so a waiting hook never outlives it.
struct Finished(Arc<EmergencyStop>);
impl Drop for Finished {
    fn drop(&mut self) {
        self.0.finished.store(true, Ordering::Release);
    }
}

/// `BanIpCommands.banIp`'s `commands.banip.info`: the count of affected players and
/// `EntitySelector.joinNames` of them (their `Player.getDisplayName`, a gray ", " between
/// them). None when no one is affected, as vanilla sends no line then.
fn ban_ip_info(names: &[Text]) -> Option<Text> {
    if names.is_empty() {
        return None;
    }
    Some(Text::translate(
        "commands.banip.info",
        &[
            Text::literal(names.len().to_string()),
            horizon_client::scoreboard_cmd::format_list(names.to_vec()),
        ],
    ))
}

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

/// `MinecraftServer.setAutoSave`: enable or disable periodic saves and report whether it changed.
pub(super) fn set_auto_save(lists: &Mutex<Lists>, enabled: bool) -> bool {
    let mut l = lists.lock().unwrap();
    let changed = l.autosave != enabled;
    l.autosave = enabled;
    changed
}

/// The replies of the console's own handlers (`console_command`) that vanilla sends with `broadcast`
/// (`sendSuccess(..., true)`): the operators hear of them. The dispatcher's commands tell them
/// themselves (`Game::feedback`).
const BROADCAST: &[&str] = &[
    "commands.banip.info",
    "commands.banip.success",
    "commands.pardonip.success",
];

impl Game<'_> {
    /// DedicatedServer.initServer and MinecraftServer.runServer.
    // The epoch starts at world open; failures before that send no lifecycle event.
    pub(super) fn run_dedicated(&mut self) -> Result<()> {
        // A worker's panic ends the process from the panic hook (`crash::install`):
        // this server has to save before that, as single player's does
        // (`world/integrated.rs`). Registered before any worker starts; the hook
        // asks the tick loop to stop and waits for the teardown's own save.
        let emergency = Arc::new(EmergencyStop::default());
        _ = emergency.server.set(std::thread::current().id());
        self.emergency_save = Some(emergency.clone());
        let registered = horizon_client::crash::on_emergency_save({
            let emergency = emergency.clone();
            move || {
                emergency.request_and_wait(Duration::from_secs(30));
            }
        });
        let finished = Finished(emergency.clone());
        let result = self.run_server_lifecycle(true, Self::run_dedicated_inner);
        // Everything the stop saves has been saved: the crashing worker may go.
        drop(finished);
        self.emergency_save = None;
        drop(registered);
        // `Main.main` returns normally on a refused data load. Preserve the
        // failure through lifecycle teardown, but don't report a game crash.
        if let Err(error) = &result
            && matches!(
                error.downcast_ref::<mod_api::__private::reload::ReloadStageError>(),
                Some(mod_api::__private::reload::ReloadStageError::DataSource(_))
            )
        {
            return Ok(());
        }
        result
    }

    /// Whether a panic on another thread asked this server to stop and save
    /// (`EmergencyStop`): the startup waits end and the ordinary teardown saves.
    pub(super) fn stopped_by_a_crash(&self) -> bool {
        self.emergency_save
            .as_ref()
            .is_some_and(|emergency| emergency.stop_requested())
    }

    /// Hand the emergency signal to a level's streaming once the server makes
    /// it (the world's at open, each other dimension's as it opens): the
    /// streaming that `run_dedicated_inner` registers first is the placeholder
    /// the world replaces, and a forced load or a save waiting on a panicked
    /// worker must see the stop.
    pub(super) fn share_emergency(&self, streaming: &horizon_client::streaming::Streaming) {
        if let Some(emergency) = &self.emergency_save {
            streaming.register_emergency(emergency.stop.clone());
        }
    }

    /// `MinecraftServer.logFullTickTime` into `DedicatedServer`'s
    /// `tickTimeLogger`, a `RemoteSampleLogger`: `useSample` broadcasts the
    /// tick-time sample (`ClientboundDebugSamplePacket`) to the connections
    /// subscribed to `dedicated_server_tick_time`, permission gate included,
    /// and only while someone is subscribed (`isTickTimeLoggingEnabled`).
    /// The integrated server's logger is the local one, so this never runs
    /// there. `started`/`method` are the tick's start and its measured
    /// duration, logged exactly as the integrated loop logs into the same
    /// chart logger.
    pub(in crate::game) fn emit_dedicated_tick_sample(
        &mut self,
        started: Instant,
        method: Duration,
    ) {
        if !self.is_dedicated_server() {
            return;
        }
        let targets = match self.lan.as_ref() {
            Some(host) => host.hub.debug_subscriber_targets(
                horizon_protocol::packets::play::debug_subscription::DEDICATED_SERVER_TICK_TIME,
            ),
            None => Vec::new(),
        };
        if targets.is_empty() {
            // Logging is disabled, but vanilla still advances the full-tick
            // clock (`logFullTickTime`'s `lastTickNanos`), so the next
            // subscribed sample does not span the whole unsubscribed gap.
            self.debug_charts.note_tick(started);
            return;
        }
        self.debug_charts.log_tick(started, method);
        let Some(sample) = self.debug_charts.tick_times.latest_sample() else {
            return;
        };
        let packet = horizon_protocol::packets::play::Clientbound::DebugSample(
            horizon_protocol::packets::play::DebugSample {
                sample: sample.to_vec(),
                kind: horizon_protocol::packets::play::remote_debug_sample_type::TICK_TIME,
            },
        );
        let body = packet.encode();
        for (_, sender) in targets {
            sender.send(body.clone());
        }
    }

    fn run_dedicated_inner(&mut self, startup_began: &mut bool) -> Result<()> {
        // This thread ticks the server (MinecraftServer.spin's priority).
        horizon_threads::favour_current();
        // Multiple hosted servers would otherwise all select the same core.
        let _core = horizon_threads::server_core::dedicated_enabled()
            .then(super::integrated::take_server_core)
            .flatten();
        // Under a Linux CPU quota with a wide affinity mask, keep region workers within the
        // process's available parallelism (distinct allowed cores before SMT siblings).
        let _worker_quota = horizon_threads::server_core::dedicated_worker_limit_enabled()
            .then(take_dedicated_worker_limit)
            .flatten();
        use horizon_client::spans::startup;
        startup::time("server.wait_rest", || self.join_world_rest())?;
        // The emergency signal reaches each level's streaming as the server
        // makes it (`share_emergency`), so its waits exit promptly on a
        // worker panic, before the teardown reaches abort_generation.
        let Setup {
            props,
            universe,
            level_name,
            port,
            started,
            allow_missing_mods,
            safe_mode,
            bonus_chest,
            force_upgrade,
            kept_pages,
        } = SETUP
            .get()
            .and_then(|m| m.lock().unwrap().take())
            .ok_or("dedicated server not prepared")?;
        // Who gets a vanilla root two mods take over, before the world's commands are built.
        self.native_commands.overrides = crate::game::native_server::command_overrides(&props.raw);
        // Main's WorldLoader: a new world's dimensions come from
        // server.properties before the server starts.
        let world_dir = std::env::current_dir()?.join(&universe).join(&level_name);
        let level_data_step = startup::step("server.level_data");
        // Main.main's `validateAndCreateAccess`, before anything reads or writes the world: a
        // world holding a symbolic link is refused, so no write goes through one, and so is a
        // world another server has open.
        horizon_client::title::world_management::validate_world_folder(&world_dir)?;
        let lock = horizon_client::save::SessionLock::acquire(&world_dir)?;
        // A native world has no `level.dat_old` recovery to run: its guard and
        // stores are validated read-only first, and only a genuinely new world
        // gets fresh generator settings written. A new world's pack selection
        // rides into world creation (`initial_packs`).
        let captured_packs: std::cell::RefCell<
            Option<horizon_client::datapack::InitialPackSelection>,
        > = std::cell::RefCell::new(None);
        let new_world = if horizon_client::save::is_native_world(&world_dir) {
            let new_world = horizon_client::save::dedicated_world_needs_creation(&world_dir)?;
            if new_world {
                *captured_packs.borrow_mut() =
                    Some(self.write_world_gen(&world_dir, &props, bonus_chest, safe_mode)?);
            } else {
                // Before anything writes the world: a refusal leaves it as it was saved.
                self.check_missing_mods(&world_dir, allow_missing_mods)?;
            }
            new_world
        } else {
            backup_recovery::prepare_dedicated_level_data(
                self,
                &world_dir,
                &level_name,
                |g| {
                    *captured_packs.borrow_mut() =
                        Some(g.write_world_gen(&world_dir, &props, bonus_chest, safe_mode)?);
                    Ok(())
                },
                |g| g.check_missing_mods(&world_dir, allow_missing_mods),
            )?
        };
        let initial_packs = captured_packs.into_inner();
        drop(level_data_step);
        if let Some(upgrade) = force_upgrade.filter(|_| !new_world) {
            force_upgrade_existing_world(&world_dir, upgrade, &lock)?;
        }
        // Main.main: the warning, then the safe selection the world loads with (`safe_mode`).
        let safe_mode = safe_mode
            .then(|| self.begin_safe_mode(&world_dir))
            .transpose()?;
        // The console thread starts first, as in initServer.
        let (tx, console) = mpsc::channel();
        std::thread::Builder::new()
            .name("Server console handler".into())
            .spawn(move || {
                let mut stdin = std::io::stdin().lock();
                while let Some(line) = read_console_line(&mut stdin) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            })?;
        // Main: Services.create loads the universe's usercache.json.
        let (mut cache, warnings) = UserCache::load(universe.join("usercache.json"));
        for warning in warnings {
            log_from("main", "WARN", &warning);
        }
        // DedicatedServer.initServer: names nobody has resolve offline only without authentication.
        cache.resolve_offline_users = !props.online_mode;
        *USER_CACHE.lock().unwrap() = Some(cache);
        // A legacy mob owner's name converts over this server's cache and
        // the profile service (`convertMobOwnerIfNecessary`), as at load.
        horizon_client::save::install_legacy_owner_resolver(legacy_mob_owner_uuid);
        // Services.create: the services' public keys, fetched in the
        // background (they check players' chat keys).
        let secure_chat = Arc::new(horizon_client::lan::SecureChat::new(
            props.enforce_secure_profile && props.online_mode,
            || {
                let discovery = profiles::discovery_url();
                profiles::fetch_profile_key_keys(&discovery).unwrap_or_else(|e| {
                    ::log::error!("{e}");
                    Vec::new()
                })
            },
        ));
        log(
            "INFO",
            &format!(
                "Starting minecraft server version {}",
                horizon_core::VANILLA_VERSION
            ),
        );
        log("INFO", "Loading properties");
        let game_mode = props.game_mode;
        log(
            "INFO",
            &format!(
                "Default game type: {}",
                GAME_MODES[game_mode as usize].to_uppercase()
            ),
        );
        let port = port.unwrap_or(props.server_port as u16);
        let init_step = startup::step("server.init");
        // MinecraftServer.initializeKeyPair (only online mode uses it).
        log("INFO", "Generating keypair");
        let online = if props.online_mode {
            Some(Arc::new(OnlineMode::generate(
                props.prevent_proxy_connections,
            )?))
        } else {
            None
        };
        log(
            "INFO",
            &format!(
                "Starting Minecraft server on {}:{port}",
                if props.server_ip.is_empty() {
                    "*"
                } else {
                    &props.server_ip
                }
            ),
        );
        if online.is_none() {
            log("WARN", "**** SERVER IS RUNNING IN OFFLINE/INSECURE MODE!");
            log(
                "WARN",
                "The server will make no attempt to authenticate usernames. Beware.",
            );
            log(
                "WARN",
                "While this makes the game possible to play without internet access, it also opens up the ability for hackers to connect with any username they choose.",
            );
            log(
                "WARN",
                "To change this, set \"online-mode\" to \"true\" in the server.properties file.",
            );
        }
        // DedicatedServer.initServer: convertOldUsers, then the name cache saved
        // when it says so, then areOldUserlistsRemoved, which stops the start.
        if convert_old_users(&props, &world_dir)
            && let Some(cache) = USER_CACHE.lock().unwrap().as_ref()
        {
            cache.save();
        }
        let left = horizon_server_files::old_users::old_userlists_left_in(Path::new("."));
        if !left.is_empty() {
            log(
                "WARN",
                "**** FAILED TO START THE SERVER AFTER ACCOUNT CONVERSION!",
            );
            log(
                "WARN",
                "** please remove the following files and restart the server:",
            );
            for name in left {
                log("WARN", &format!("* {name}"));
            }
            return Ok(());
        }
        let mut lists = Lists::load()?;
        lists.use_whitelist = props.white_list;
        lists.enforce_whitelist = props.enforce_whitelist;
        lists.op_level = props.op_permission_level;
        lists.player_idle_timeout = props.player_idle_timeout;
        self.regions.global.idle_minutes.store(
            props.player_idle_timeout,
            std::sync::atomic::Ordering::Relaxed,
        );
        let lists = Arc::new(Mutex::new(lists));
        self.server_lists = Some(lists.clone());
        // Load `[entities]` before mod startup hooks and level opens so mods reading or
        // partially overriding spawn limits see `server.toml`'s configured defaults.
        load_entities();
        // Apply the ticket policy before the first level restores saved portal tickets.
        self.exploits = load_exploits();
        drop(init_step);
        log("INFO", &format!("Preparing level \"{level_name}\""));
        let before_world_step = startup::step("server.before_world");
        let folder = world_dir.to_string_lossy().into_owned();
        // The mods' common and server configs, read before the server starts.
        self.native_configs_server_start(&world_dir, true);
        if !new_world {
            biome_regions::choose(&world_dir, &lock)?;
        }
        // Read before the levels are made: each one's block ticks take it (`Levels::new_ticks`).
        self.levels
            .set_max_chained_neighbor_updates(props.max_chained_neighbor_updates);
        // `max-world-size` limits every level's border (`MinecraftServer.createLevels`): set before
        // the world's levels read their borders.
        self.levels.set_absolute_max_size(props.max_world_size);
        let feature_seed_salt = parse_feature_seed_salt(props.raw.get(FEATURE_SEED_SALT_PROPERTY))
            .map_err(|why| {
                format!(
                    "{FEATURE_SEED_SALT_PROPERTY}: {why}; use a decimal or 0x-prefixed hexadecimal 64-bit integer, or remove the line"
                )
            })?;
        self.levels.set_feature_seed_salt(feature_seed_salt);
        if feature_seed_salt != 0 {
            log(
                "INFO",
                "Feature decoration seed salting enabled (horizon-feature-seed-salt)",
            );
        }
        let structure_seed_salt =
            parse_feature_seed_salt(props.raw.get(STRUCTURE_SEED_SALT_PROPERTY)).map_err(
                |why| {
                    format!(
                        "{STRUCTURE_SEED_SALT_PROPERTY}: {why}; use a decimal or 0x-prefixed hexadecimal 64-bit integer, or remove the line"
                    )
                },
            )?;
        self.levels.set_structure_seed_salt(structure_seed_salt);
        if structure_seed_salt != 0 {
            log(
                "INFO",
                "Structure placement seed salting enabled (horizon-structure-seed-salt)",
            );
        }
        // The registries the server sends are read on a helper thread while the world prepares, as
        // single player's server thread does (`integrated::serve`): they need only the item data.
        // The world's open adopts them, only without data packs of its own, before its mod hooks
        // can ask for them.
        let sync = super::lan::sync::preload_sync_data(&self.res.core.item_data);
        let startup_control = self.control.take().map(StartupControl::start).transpose()?;
        let mut request = WorldRequest::new(
            &folder,
            Some(&level_name),
            Some(props.seed),
            game_mode == 1,
            None,
            Arc::new(crate::game::api_values::game_rule_registry()),
        )?
        .with_feature_seed_salt(feature_seed_salt)
        .with_structure_seed_salt(structure_seed_salt)
        // Keep the original guard until safe mode has saved or rolled back, even
        // if preparation drops the request or the prepared world on error.
        .with_session_lock(lock.clone());
        request.initial_packs = initial_packs;
        drop(before_world_step);
        let prepared = self.prepare_world_and_rules(request)?;
        let hooks_step = startup::step("server.hooks");
        *startup_began = true;
        self.native_server_about_to_start(true);
        self.gather_permission_nodes(&props.permission_handler);
        self.native_server_starting(true);
        self.native_lifecycle_open_started();
        // `finish_open_world` loads the data packs, which admits the reloadable registries (WorldLoader)
        // before the server listens or reports Ready.
        let provenance = startup::time("server.provenance", || load_provenance(&world_dir))?;
        prepared.save.set_provenance(provenance.is_some());
        drop(hooks_step);
        startup::time("server.open_world", || {
            self.finish_open_world_with_sync(prepared, sync)
        })?;
        // Main.main's `access.saveDataTag`: the packs loaded, so their selection is the world's.
        if let Some(safe_mode) = safe_mode {
            safe_mode.keep(self);
        }
        drop(lock);
        // Two mods take over one vanilla root and no `command-override` line picks one.
        let conflicts = self.native_commands.conflicts();
        if !conflicts.is_empty() {
            return Err(conflicts.join("; ").into());
        }
        if new_world {
            self.level.hardcore = props.hardcore;
        }
        // The single-player host's state is not used: players have their own files.
        self.level.position = None;
        // DedicatedServer.initServer: worldData.setGameType; forceDifficulty.
        // `load_world` restored difficulty from level.dat; server.properties wins
        // (vanilla's forceDifficulty), including health_rules used for despawn (arismoko/horizon#4694).
        self.set_default_game_mode(game_mode);
        // MinecraftServer.setDifficulty: a hardcore world is always hard.
        self.ui.difficulty = if self.level.hardcore {
            3
        } else {
            props.difficulty as u8
        };
        self.level.set_difficulty(self.ui.difficulty);
        self.sync_rules();
        // DedicatedServer.initServer: a legacy `announce-player-achievements`
        // sets the show_advancement_messages rule once, as the file is read.
        if let Some(announce) = props.announce_player_achievements {
            let value = horizon_client::gamerules::Value::Bool(announce);
            if self.ui.rules.set("show_advancement_messages", value) {
                self.game_rule_changed("minecraft:show_advancement_messages", value, None);
            }
        }
        // ChunkMap.setServerViewDistance clamps the view distance to 2..32; the simulation
        // distance goes to PlayerList and the DistanceManager as written, so 0 or 1 tick less
        // than 2 (the tickets floor their level at 0).
        self.settings.render_distance = props.view_distance.clamp(2, 32);
        self.settings.simulation_distance = props.simulation_distance;
        // Nothing is kept around the spawn while nobody is on.
        self.streaming.radius = -1;
        startup::time("server.settle_spawn", || self.settle_spawn())?;
        if self.level.spawn.is_none() {
            // A stop signal ended the search: the ordinary teardown saves, and the next start
            // searches again.
            return Ok(());
        }
        startup::time("server.prepare_levels", || self.prepare_levels())?;
        let net_step = startup::step("server.net_config");
        let gate_lists = lists.clone();
        let gate: LoginGate = Arc::new(move |address, uuid, name| {
            // `ServerActivityMonitor.reportLoginActivity`: a login attempt, however it ends. The management
            // protocol's `server/activity` notification is rate limited from these.
            events::record_server("login_activity", serde_json::json!({}));
            let user = NameAndId {
                id: uuid,
                name: name.to_owned(),
            };
            let refusal = gate_lists.lock().unwrap().login_refusal(address, &user);
            let (text, ban) = refusal?;
            // The lists are free again: a mod's `player_login_refused` may read them.
            Some(match ban {
                Some(ban) => {
                    ban_screen::BAN_SCREEN.text(&user, address.ip(), ban, text, ban_screen::WAIT)
                }
                None => text,
            })
        });
        let bypass_lists = lists.clone();
        // DedicatedServer's constructor: `enable-code-of-conduct` reads the
        // `codeofconduct` folder, and a folder it can't read stops the start.
        let code_of_conducts = if props.code_of_conduct {
            horizon_client::lan::code_of_conduct::read(std::path::Path::new("codeofconduct"))?
        } else {
            Vec::new()
        };
        let favicon = std::fs::read("server-icon.png")
            .ok()
            .filter(|b| png_size(b) == Some((64, 64)));
        // Behind a Velocity proxy: `forwarding.secret` in the server folder, like the proxy's own file.
        let forwarding_secret = forwarding_secret(online.is_some())?;
        // `[transfer]` on: a player's only way in must be the proxy, or one who joins this server
        // directly finds the older copy of itself that a hand-over left here, and items double.
        let transfers = self
            .options
            .transfers
            .clone()
            .map(horizon_client::lan::arrivals::Transfers::new);
        if transfers.is_some() && forwarding_secret.is_none() {
            return Err("server.toml's [transfer] is on, but players can join this server without the proxy: \
                 turn on Velocity forwarding (forwarding.secret, docs/velocity-forwarding.md) or turn [transfer] off"
                .into());
        }
        // What the server keeps of the far terrain it samples (read before any is).
        horizon_client::lod_net::configure(horizon_client::lod_net::Caches::from_properties(
            props.raw.get(horizon_client::lod_net::MEMORY_PROPERTY),
            props.raw.get(horizon_client::lod_net::DISK_PROPERTY),
        ));
        let accept_older_clients = props
            .raw
            .get(horizon_client::lan::ACCEPT_OLDER_CLIENTS)
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
        // `server-ip` goes through vanilla's `InetAddress.getByName`: a name
        // binds the address it names, and one that names nothing fails the
        // start instead of quietly listening on every interface.
        let bind = match bind_address(&props.server_ip) {
            Ok(bind) => bind,
            Err(e) => {
                log("WARN", "**** FAILED TO BIND TO PORT!");
                log("WARN", &format!("The exception was: {e}"));
                log("WARN", "Perhaps a server is already running on that port?");
                return Ok(());
            }
        };
        let net = NetConfig {
            bind,
            port,
            motd: props.motd.clone(),
            max_players: props.max_players.max(0) as usize,
            compression_threshold: props.network_compression_threshold,
            rate_limit: props.rate_limit,
            enable_status: props.enable_status,
            allowed_connection_ids: props.allowed_connection_id_list(),
            status_contact_details: props.status_contact_details.clone(),
            enable_legacy_status: props.enable_legacy_status,
            hide_online_players: props.hide_online_players,
            favicon,
            secure_chat: Some(secure_chat),
            accepts_transfers: props.accepts_transfers,
            announce: false,
            listen: true,
            bypasses_limit: Some(Arc::new(move |uuid| {
                bypass_lists
                    .lock()
                    .unwrap()
                    .ops
                    .entries()
                    .iter()
                    .any(|e| e.user.id == uuid && e.bypasses_player_limit)
            })),
            gate: Some(gate),
            online,
            forwarding_secret,
            arrivals: transfers.as_ref().map(|t| t.expected.clone()),
            log: Some(NetLog {
                write: Arc::new(log_from),
                lang: Arc::new(horizon_client::net::load_language(&self.options.resources)),
                log_ips: props.log_ips,
            }),
            resource_pack: props.resource_pack.clone(),
            code_of_conducts,
            // DedicatedServer.serverLinks: `bug-report-link` as the only link
            // (ServerLinks.KnownLinkType.BUG_REPORT is id 0).
            levels: self.level_shapes.clone(),
            horizon_clients_only: props
                .raw
                .get(horizon_client::lan::HORIZON_CLIENTS_ONLY)
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("true")),
            accept_older_clients,
            // The packets of every release from 1.20.5 to 26.2 are translated now, so a server that accepts
            // older clients lets them play.
            older_clients_play: accept_older_clients,
            lod_distance: horizon_client::lod_net::distance_property(
                props.raw.get(horizon_client::lod_net::PROPERTY),
            ),
            server_links: if props.bug_report_link.is_empty() {
                Vec::new()
            } else if super::server_links::valid_untrusted_uri(&props.bug_report_link) {
                vec![horizon_protocol::packets::configuration::ServerLink {
                    kind: horizon_protocol::packets::configuration::ServerLinkKind::Known(0),
                    link: props.bug_report_link.clone(),
                }]
            } else {
                log(
                    "WARN",
                    &format!("Failed to parse bug link {}", props.bug_report_link),
                );
                Vec::new()
            },
            owner_profile: None,
            singleplayer_profile: None,
        };
        let config = HubConfig {
            allow_flight: props.allow_flight,
            default_game_mode: game_mode,
            guest_commands: true,
            force_game_mode: props.force_game_mode,
            hardcore: self.level.hardcore,
            view_distance: props.view_distance.clamp(2, 32),
            simulation_distance: props.simulation_distance,
            dimension: self.dim.id().to_owned(),
            levels: self.level_shapes.clone(),
            level_seeds: self.levels.runtime.seeds(),
            seed: self.level.seed,
            max_players: props.max_players.max(0) as usize,
            integrated: false,
        };
        let settings = LanSettings {
            port,
            guest_commands: true,
            force_game_mode: props.force_game_mode,
        };
        drop(net_step);
        let host_step = startup::step("server.lan_host");
        if let Err(e) = self.lan_host(settings, net, config) {
            log("WARN", "**** FAILED TO BIND TO PORT!");
            log("WARN", &format!("The exception was: {e}"));
            log("WARN", "Perhaps a server is already running on that port?");
            return Ok(());
        }
        if let Some(transfers) = transfers
            && let Some(host) = self.lan.as_mut()
        {
            let s = &transfers.settings;
            log(
                "INFO",
                &format!(
                    "Transfers on (server.toml [transfer]): players expected for {} s ({} s at most, {} at once), frozen for {} ticks and held for {} ticks at most",
                    s.expect.as_secs(),
                    s.max_expect.as_secs(),
                    s.max_expected,
                    s.max_freeze_ticks,
                    s.max_hold_ticks
                ),
            );
            host.hub.transfers = Some(transfers);
        }
        drop(host_step);
        let tail_step = startup::step("server.tail");
        self.sync_ops(&lists);
        let anticheat = load_anticheat();
        let anticheat_on = anticheat.enabled;
        let chat_filter = load_chat_filter();
        // The server's rule, kept on the server side: the window's own PvP option stays the
        // player's and is never overwritten by server.toml.
        self.set_pvp_legacy_rules(load_combat());
        self.read_runtime_level_cap(|key| props.raw.get(key));
        self.set_mod_http(load_mod_http());
        // Horizon's far ring (docs/hosting.md): server.toml's `max_view_distance`.
        let far = props
            .raw
            .get(FAR_PROPERTY)
            .and_then(|v| v.trim().parse::<i32>().ok())
            .unwrap_or(0)
            .max(0);
        let (registry, biomes) = (self.pack.assets.registry, self.res.biomes().clone());
        if let Some(host) = self.lan.as_mut() {
            if far > host.hub.config.view_distance {
                host.hub.far = Some(horizon_client::lan::far::Far::new(far, registry, biomes));
                log(
                    "INFO",
                    &format!("Sending saved chunks up to {far} chunks away (max_view_distance)"),
                );
            }
            if supervised()
                && let Err(error) = host.hub.load_restart_players(&world_dir)
            {
                log(
                    "WARN",
                    &format!("Could not restore restart protection: {error}"),
                );
            }
            host.hub.set_anticheat(anticheat);
            let folder = std::path::Path::new("");
            if let Err(error) = host.hub.keep_anticheat_case_numbers(folder) {
                log(
                    "WARN",
                    &format!("[Anticheat] a restart may use case numbers again: {error}"),
                );
            }
            host.hub.set_chat_filter(chat_filter);
            host.hub.set_provenance(provenance);
            warn_removed_filter();
            if let Some(warning) = removed_moderation_warning(
                std::path::Path::new("chat-filter-mutes.json"),
                &lists.lock().unwrap().bans,
                horizon_server_files::duration::now_millis(),
                running,
            ) {
                log("WARN", &warning);
            }
            // The viewed areas' chunk caps (arismoko/horizon#3716): server.toml's `max_viewed_*` settings.
            let (caps, clamped) = viewed::ViewedCaps::from_properties(|key| props.raw.get(key));
            if let Some(asked) = clamped {
                let max = viewed::MAX_LOADED_PER_PLAYER;
                log(
                    "WARN",
                    &format!(
                        "max_viewed_loaded_chunks is {asked}, but a client keeps at most {max} \
                         columns of a viewed level: using {max}"
                    ),
                );
            }
            host.hub.viewed.caps = caps;
            host.hub.spawn_protection = props.spawn_protection;
            host.hub.chat_spam_threshold = props.chat_spam_threshold_seconds.wrapping_mul(20);
            host.hub.command_spam_threshold = props.command_spam_threshold_seconds.wrapping_mul(20);
            // Off: an operator's commands reach no other player, only the log.
            host.hub.admin_feedback_to_ops = props
                .raw
                .get(ADMIN_FEEDBACK_PROPERTY)
                .is_none_or(|v| v.trim() != "false");
        }
        if self.provenance_on()
            || self
                .lan
                .as_ref()
                .is_some_and(|h| h.hub.anticheat_command_level().is_some())
        {
            self.refresh_provenance_commands();
        }
        drop(tail_step);
        log(
            "INFO",
            &format!(
                "Done ({:.3}s)! For help, type \"help\"",
                started.elapsed().as_secs_f64()
            ),
        );
        // DedicatedServer.initServer ends with saveEverything(false, true, true).
        if self.save_game_if_storage_healthy(true)? {
            self.log_saved_levels();
        }
        startup::time("server.give_back_pages", || drop(kept_pages));
        if let Some(host) = self.lan.as_mut() {
            host.hub.entity_range_percent = props.entity_broadcast_range_percentage;
        }
        // The dedicated server's open is complete before its first tick.
        self.native_lifecycle_world_ready();
        let virtual_operator = virtual_op::load_settings();
        let mut state = ServerState {
            lists,
            console,
            empty_ticks: 0,
            empty_since: None,
            given_back: 0,
            released_at: Instant::now(),
            pause_when_empty_seconds: props.pause_when_empty_seconds,
            ticks: Default::default(),
            paused: false,
            broadcast_console: props.broadcast_console_to_ops,
            broadcast_rcon: props.broadcast_rcon_to_ops,
            op_level: props.op_permission_level,
            game_mode: props.game_mode,
            force_game_mode: props.force_game_mode,
            report: None,
            memory_due: None,
            perf: horizon_client::server_perf::ServerPerf::new(
                0.0,
                self.options.spikes.unwrap_or(SLOW_TICK_MS),
            ),
            perf_epoch: Instant::now(),
            horizon: horizon_client::server_perf::horizon_options(
                if self.lan.as_ref().is_some_and(|h| h.hub.far.is_some()) {
                    far as u32
                } else {
                    0
                },
                horizon_client::lod_net::distance_property(
                    props.raw.get(horizon_client::lod_net::PROPERTY),
                ),
                anticheat_on,
            ),
            compression: props.network_compression_threshold,
            view: (
                props.view_distance.clamp(2, 32) as u32,
                props.simulation_distance.max(0) as u32,
            ),
            max_players: props.max_players.max(0) as usize,
            virtual_operator,
        };
        horizon_client::server_perf::warm_hardware();
        if let Some(file) = std::env::var_os("HORIZON_TRACE").filter(|f| !f.is_empty()) {
            self.record_report(
                &mut state,
                &report::Plan {
                    seconds: report::MAX_SECONDS,
                    samples: false,
                    timeline: true,
                    file: Some(file.into()),
                    trigger: Trigger::Env,
                    sampler: Default::default(),
                },
            );
        }
        // Keep answering server-events until every startup stage (including the listen attempt)
        // is complete; the first tick can then take over the same endpoint.
        if let Some(startup) = startup_control {
            self.control = startup.finish(false);
        }
        let mut next = Instant::now();
        // The panic that ended the tick loop, when one did.
        let mut crashed: Option<String> = None;
        let mut loop_err: Option<Box<dyn std::error::Error>> = None;
        self.fns.permission = Some(props.function_permission_level.clamp(0, 4) as u8);
        let watchdog = Watchdog::start(props.max_tick_time);
        let _stop_watchdog = StopWatchdog(watchdog.clone());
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
        while !self.stop_now(&state) {
            self.server_tick_deadline = Some(next + self.clock.tick_duration());
            let tick_start = Instant::now();
            // The parts of the tick outside `tick_server`, as top-level spans of a captured or slow tick
            // (`server_prelude` with `server_console`, `server_after`; `tick_other` is the rest).
            let stretch = horizon_client::server_perf::spans::Stretch::start();
            if let Some(watchdog) = &watchdog {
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
                    self.console_line(&mut state, &line);
                    self.hold_console_scatter(Vec::new(), None);
                }
                self.poll_server_control(&mut state);
            }));
            if let Err(payload) = prelude {
                crashed = Some(panic_message(payload.as_ref()));
                break;
            }
            let console_span = horizon_client::spans::Span {
                depth: 1,
                ..stretch.span("server_console")
            };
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
            self.give_memory_back_when_empty(&mut state, players, Instant::now());
            if paused && state.empty_ticks == pause_after {
                log(
                    "INFO",
                    &format!(
                        "Server empty for {} seconds, pausing",
                        state.pause_when_empty_seconds
                    ),
                );
                // The pause transition is an autosave, not a forced /save-all.
                if auto_save(&state)
                    && let Err(err) = self.save_game_if_storage_healthy(true)
                {
                    loop_err = Some(err);
                    break;
                }
            }
            if !paused && !auto_save(&state) {
                // `MinecraftServer.autoSave` keeps its schedule while every level's
                // `noSave` flag is set, but writes nothing. The tick below counts down
                // once, so reset one tick early when this save would have been due.
                if self.ticks_until_autosave <= 1 {
                    self.ticks_until_autosave = self.next_autosave_interval() + 1;
                }
            }
            // `MinecraftServer.tickServer`: a pause keeps connections running.
            // Horizon also collects outstanding chunk work without simulation.
            // `MinecraftServer.runServer` catches what the tick throws, writes the crash
            // report and still stops the server (saves). A panic here does the same.
            let prelude_span = stretch.span("server_prelude");
            // What Parallel Tick's Auto measures: the server tick alone. The readings start here,
            // after the console, the control socket and the pause/autosave bookkeeping above, and
            // not at `tick_start` (the top of the turn), which covers all of that for /tick query.
            let began = Instant::now();
            let tick_cpu = horizon_client::spans::thread_cpu();
            let slow_ms = state.perf.slow_threshold_ms();
            let capturing = state.perf.capturing();
            let mut tick_detail = None;
            let ticked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut detail = |timing: super::levels::TickTiming| {
                    if capturing || timing.wall_ms > slow_ms {
                        tick_detail = Some(horizon_client::server_perf::TickDetail {
                            cpu_ms: timing.cpu_ms,
                            spans: timing.raw,
                        });
                    }
                };
                match &mut state.report {
                    Some(recording) => {
                        let sampled = recording.sample_next();
                        super::tick_profile::set_sampling(sampled);
                        let ticked = self.tick_server_spans(paused, |timing| {
                            recording.add(sampled);
                            detail(timing)
                        });
                        super::tick_profile::set_sampling(false);
                        ticked
                    }
                    None => self.tick_server_spans(paused, detail),
                }
            }));
            match ticked {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    loop_err = Some(err);
                    break;
                }
                Err(payload) => {
                    crashed = Some(panic_message(payload.as_ref()));
                    break;
                }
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
            let after = horizon_client::server_perf::spans::Stretch::start();
            if let Some(host) = self.lan.as_mut() {
                host.hub.drain_provenance_alerts();
                host.hub.drain_provenance_reports(|line| log("INFO", line));
            }
            if state.report.as_ref().is_some_and(report::Recording::done) {
                self.finish_perf_capture(&mut state, StopReason::Normal);
            }
            self.serve_perf_requests(&mut state);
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
            // MinecraftServer.tickServer records each tick's time, for /tick query (and the status).
            let took = tick_start.elapsed();
            self.clock.record(took);
            // logFullTickTime: the tick-time sample goes to the connections
            // subscribed to it, as RemoteSampleLogger.useSample sends it.
            self.emit_dedicated_tick_sample(began, tick_method);
            super::health::record_tick(took);
            if let Some(host) = self.lan.as_mut() {
                host.hub.anticheat_record_tick_duration(took);
            }
            let whole = stretch.span("tick");
            if let Some(detail) = tick_detail.as_mut() {
                horizon_client::server_perf::spans::complete_tick(
                    detail,
                    whole,
                    &[console_span, prelude_span, after.span("server_after")],
                );
            }
            state.perf.tick(
                state.perf_epoch.elapsed().as_secs_f64(),
                whole.ms,
                tick_detail.take(),
                || self.perf_world_counts(),
                || self.wire_bytes(),
            );
            self.poll_server_memory_snapshot(&mut state);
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
        if let Some(watchdog) = &watchdog {
            watchdog.running.store(false, Ordering::Relaxed);
        }
        // Always despawn any active virtual operator (closing its native menu) on both normal and
        // error/panic exits, without letting a close-hook panic prevent the shutdown save.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.despawn_virtual_operator();
        }));
        self.finish_perf_capture(&mut state, StopReason::Shutdown);
        let done = report::log_saved(&mut state.perf, true);
        self.perf_captures_done(done);
        if let Some(message) = crashed {
            std::panic::resume_unwind(Box::new(message));
        }
        match loop_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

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
            self.spawn_player()?;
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

    pub(super) fn ban_ip_target(&self, target: &str) -> Option<String> {
        if target.parse::<std::net::IpAddr>().is_ok() {
            Some(target.to_owned())
        } else {
            self.lan
                .as_ref()
                .and_then(|h| {
                    h.hub
                        .guests
                        .iter()
                        .find(|g| g.participates_online() && g.name.eq_ignore_ascii_case(target))
                        .map(|g| g.address.ip().to_string())
                })
                .or_else(|| {
                    self.away_status_players()
                        .find(|p| p.name.eq_ignore_ascii_case(target))
                        .map(|p| p.address.ip().to_string())
                })
        }
    }

    /// Online players matching `ip` (canonical address), here and in resident worker regions.
    pub(super) fn ip_ban_player_names(&self, ip: &str) -> Vec<(u128, String)> {
        // By the canonical address, as the login check finds a ban: a client on
        // `::ffff:192.0.2.1` is on `192.0.2.1`.
        let Ok(ip) = ip.parse::<std::net::IpAddr>().map(|ip| ip.to_canonical()) else {
            return Vec::new();
        };
        let mut out: Vec<(u128, String)> = self.lan.as_ref().map_or_else(Vec::new, |h| {
            h.hub
                .guests
                .iter()
                .filter(|g| g.participates_online() && g.address.ip().to_canonical() == ip)
                .map(|g| (g.uuid, g.name.clone()))
                .collect()
        });
        for p in self.away_status_players() {
            if p.address.ip().to_canonical() == ip && !out.iter().any(|(uuid, _)| *uuid == p.uuid) {
                out.push((p.uuid, p.name.clone()));
            }
        }
        out
    }

    /// Network players `BanIpCommands` and the management service disconnect for an address.
    pub(super) fn ip_ban_players(&self, ip: &str) -> Vec<u128> {
        self.ip_ban_player_names(ip)
            .into_iter()
            .map(|(uuid, _)| uuid)
            .collect()
    }

    /// The players this game holds, idle longer than the timeout, are kicked: at the end of each tick of the
    /// server's own game and of every region. `PlayerList.tick` reads `MinecraftServer.playerIdleTimeout` every
    /// tick, so `/setidletimeout` changes it while the server runs.
    pub(in crate::game) fn kick_idle_players(&mut self) {
        // Every region asks every tick: no lock for it.
        let minutes = (self.regions.global.idle_minutes).load(std::sync::atomic::Ordering::Relaxed);
        if minutes > 0 {
            self.kick_idle(minutes);
        }
    }

    /// ServerGamePacketListenerImpl.tick: players idle longer than the
    /// timeout are kicked.
    pub(super) fn kick_idle(&mut self, minutes: i32) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let idle: Vec<u32> = host
            .hub
            .guests
            .iter()
            .filter(|g| {
                let idle_ticks = host.hub.ticks.saturating_sub(g.last_action_tick);
                g.participates_online() && idles_out(idle_ticks, minutes, g.won_game)
            })
            .map(|g| g.conn)
            .collect();
        for conn in idle {
            host.hub
                .kick(conn, translatable("multiplayer.disconnect.idling", &[]));
        }
    }

    /// Ops' permission levels for the hub (PlayerList.getProfilePermissions).
    pub(super) fn sync_ops(&mut self, lists: &Arc<Mutex<Lists>>) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.ops = lists
            .lock()
            .unwrap()
            .ops
            .entries()
            .iter()
            .map(|e| (e.user.id, e.level as u8))
            .collect();
        self.resend_commands_filtered();
        // The players of the other regions get their levels again too.
        self.server_lists_changed();
    }

    /// The mods' say on `user` getting the permission level `new` (0 for `deop`) in the
    /// operator list: true when one canceled it. The old level is the entry's, else 0.
    pub(super) fn permission_change(
        &mut self,
        lists: &Arc<Mutex<Lists>>,
        user: &NameAndId,
        new: i32,
    ) -> bool {
        let old = lists.lock().unwrap().ops.get(user).map_or(0, |e| e.level);
        let entity = self
            .lan
            .as_ref()
            .and_then(|h| {
                h.hub
                    .guests
                    .iter()
                    .find(|g| g.participates_online() && g.uuid == user.id)
            })
            .map(|g| g.entity_id);
        let mut cancel = false;
        self.native_permissions_changed(
            user.id,
            entity,
            &user.name,
            PermissionLevel::from_level(old),
            PermissionLevel::from_level(new),
            &mut cancel,
        );
        cancel
    }

    /// `Services.nameToIdCache().get(name)`: the user cache, else the profile
    /// service, else (offline) the offline player.
    pub(super) fn resolve_name(&self, name: &str) -> Option<NameAndId> {
        USER_CACHE.lock().unwrap().as_mut().and_then(|cache| {
            cache.get_by_name(name, |lower| {
                let found = profiles::find_by_name(&profiles::discovery_url(), lower);
                if found.is_none() {
                    log("WARN", &format!("Couldn't find profile with name: {lower}"));
                }
                found
            })
        })
    }

    pub(in crate::game) fn schedule_restart(&self, reason: &str) -> Text {
        if supervised()
            && let Some(host) = &self.lan
        {
            return host.hub.schedule_restart(reason);
        }
        Text::translate("horizon.commands.restart.unsupervised", &[])
    }

    /// MinecraftServer.sendSystemMessage: what the console is told; while
    /// the console runs a command, the replies vanilla broadcasts go to the
    /// operators too.
    fn console_reply(&mut self, text: Text) {
        log("INFO", &format!("System chat: {}", text.plain()));
        if self.console_broadcast.is_some()
            && text
                .translation_key()
                .is_some_and(|k| BROADCAST.contains(&k))
        {
            self.broadcast_to_admins(text);
        }
    }

    /// One console line, then the operators' share of its feedback.
    fn console_line(&mut self, state: &mut ServerState, line: &str) {
        self.console_line_telling(state, line, state.broadcast_console);
    }

    /// A console line that also ran in other regions (region_scatter.rs) is told once they have answered:
    /// the lines of the regions where it did something, or the console's own failure. `output` is what the line
    /// logged meanwhile and `reply` where the answer goes (the control socket's request), if it came from there.
    pub(in crate::game) fn hold_console_scatter(
        &mut self,
        output: Vec<String>,
        reply: Option<std::sync::mpsc::Sender<String>>,
    ) -> bool {
        let Some((scattered, local)) = self.regions.console_scattered.take() else {
            return false;
        };
        self.regions.tasks.gather(
            scattered,
            local,
            Box::new(move |_game, local, got| {
                let mut output = output;
                for line in crate::game::region_tasks::merged_lines(local, got) {
                    output.push(line.plain());
                    // The dispatchers told the operators already: the console only logs.
                    log("INFO", &format!("System chat: {}", line.plain()));
                }
                if let Some(reply) = reply {
                    let _ = reply.send(serde_json::json!({ "output": output }).to_string());
                }
            }),
            self.regions.abandoned.as_deref(),
        );
        true
    }

    /// A server log line that is not part of an RCON command's reply.
    pub(super) fn log_outside_rcon_reply(&self, level: &str, message: &str) {
        let held = self.rcon_source.then(|| CAPTURE.take());
        log(level, message);
        if let Some(held) = held {
            CAPTURE.set(held);
        }
    }

    /// One console line run as `RconConsoleSource` runs an RCON command: the same console at level 4,
    /// its source named `Rcon`, and the operators told when `broadcast-rcon-to-ops` is on.
    fn rcon_line(&mut self, state: &mut ServerState, line: &str) {
        self.rcon_source = true;
        self.console_line_telling(state, line, state.broadcast_rcon);
        self.rcon_source = false;
    }

    /// `console_line` with `inform` as `CommandSource.shouldInformAdmins`.
    fn console_line_telling(&mut self, state: &mut ServerState, line: &str, inform: bool) {
        // No region comes home for the console: a command on a place runs in the region that owns it, one on targets
        // in the regions that hold them, and what only the server keeps here (region_scatter.rs). `save-all` saves
        // each region's own part on its thread (region_saves.rs).
        self.console_broadcast = Some(inform);
        self.console_command(state, line);
        self.console_broadcast = None;
        if self.lan.is_some() {
            self.run_level_teleports();
            self.send_admin_feedback(None);
        }
        self.admin_feedback.clear();
    }

    /// `MinecraftServer.createCommandSourceStack`: the console's source is
    /// bound to the overworld, whichever level the last server tick left in
    /// place (the last one ticked, often the nether). Its commands run there
    /// and the level in place is put back afterwards.
    pub(super) fn as_console_in_overworld<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let back = console_level(self.dim).and_then(|dim| self.enter_command_level(dim));
        let source = super::commands::execute::Source {
            silent: false,
            ..self.server_source()
        };
        let outer = self.command_source.replace(source);
        let out = self.as_console(f);
        self.command_source = outer;
        if let Some(back) = back {
            self.enter_command_level(back);
        }
        out
    }

    /// `ServerCommandEvent` / `RemoteServerCommandEvent`: the mods hear a console or RCON line
    /// (as `console_command` reads it: one leading slash already dropped) before it is read; false when one canceled it.
    fn console_line_allowed(&mut self, line: &str) -> bool {
        let mut canceled = false;
        self.native_console_command(mod_api::__private::ConsoleCommandCall {
            line,
            source: if self.rcon_source { "rcon" } else { "console" },
            canceled: &mut canceled,
        });
        !canceled
    }

    /// Console `/ban-ip <target> [reason]`: resolves local or worker-region players, updates the shared
    /// IP ban list, notifies worker regions (`server_lists_changed`), reports affected players, and kicks them.
    pub(in crate::game) fn console_ban_ip(&mut self, lists: &Arc<Mutex<Lists>>, rest: &[&str]) {
        if rest.is_empty() {
            return;
        }
        let lit = |s: &str| Text::literal(s.to_owned());
        let target = rest[0];
        let ip = self.ban_ip_target(target);
        let Some(ip) = ip else {
            self.console_reply(Text::translate("commands.banip.invalid", &[]));
            return;
        };
        let reason = (rest.len() > 1).then(|| rest[1..].join(" "));
        let added = lists.lock().unwrap().ban_ip(&ip, reason.clone());
        if !added {
            self.console_reply(Text::translate("commands.banip.failed", &[]));
            return;
        }
        // Notify resident worker regions so they reconcile the updated IP ban list.
        self.server_lists_changed();
        self.console_reply(Text::translate(
            "commands.banip.success",
            &[
                lit(&ip),
                reason.as_deref().map_or_else(
                    || Text::translate("multiplayer.disconnect.banned.reason.default", &[]),
                    lit,
                ),
            ],
        ));
        let banned = self.ip_ban_player_names(&ip);
        let names: Vec<Text> = banned
            .iter()
            .map(|(uuid, name)| self.player_text(name, *uuid))
            .collect();
        if let Some(info) = ban_ip_info(&names) {
            self.console_reply(info);
        }
        for (uuid, _) in banned {
            self.kick_uuid(uuid, translatable("multiplayer.disconnect.ip_banned", &[]));
        }
    }

    /// `DedicatedServer.handleConsoleInputs` and `DedicatedServer.runCommand`: one console or RCON line,
    /// run as the server (permission level 4) through `Commands.performPrefixedCommand`. Horizon's own
    /// console commands and the few vanilla ones not moved to the dispatcher yet are here; everything
    /// else, `op`, `deop`, `ban`, `pardon`, `whitelist`, `banlist`, `list`, `stop`, `kick` and `save-*`
    /// included, goes to the game's dispatcher, where `GameProfileArgument` and `EntityArgument`
    /// read selectors and Brigadier refuses what is left over (`command.unknown.argument`).
    fn console_command(&mut self, state: &mut ServerState, line: &str) {
        let lists = state.lists.clone();
        self.console_builtin(Some(state), &lists, line, true);
    }

    /// The console's line as `console_command` runs it, with only the lists a mod can reach.
    /// With `dispatch` off, a line no dedicated-only command takes is not run and the answer is
    /// false (a mod's `Commands::run_console_command` hands it to the game's dispatcher itself);
    /// without `state` the commands that need the tick loop's own state (`horizon-report`,
    /// `horizon-trace`) answer that they cannot run. True when the line was taken.
    /// This is `DedicatedServer.handleConsoleInputs` for one line.
    pub(in crate::game) fn console_builtin(
        &mut self,
        state: Option<&mut ServerState>,
        lists: &Arc<Mutex<Lists>>,
        line: &str,
        dispatch: bool,
    ) -> bool {
        let line = line.strip_prefix('/').unwrap_or(line);
        // Only typed console and RCON input is heard (`ServerCommandEvent`); a mod's own
        // `run_console_command` is not, as Paper's `dispatchCommand` is not.
        if dispatch && !self.console_line_allowed(line) {
            // A mod refused the line: it counts as taken, so nothing else runs it.
            return true;
        }
        let mut words = line.split_whitespace();
        let Some(command) = words.next() else {
            return false;
        };
        let rest: Vec<&str> = words.collect();
        // A vanilla root a mod took over (`replace_vanilla_commands`) skips the console's own
        // commands below and goes to the dispatcher, where the mod's command is.
        let command = if self.native_commands.taken(command).is_some() {
            ""
        } else {
            command
        };
        let lit = |s: &str| Text::literal(s.to_owned());
        #[cfg(feature = "state-digest")]
        if command == "digest-sync" {
            match self.as_console_in_overworld(|g| g.state_digest_sync(&rest)) {
                Ok(()) => log("INFO", "digest-sync done"),
                Err(e) => log("WARN", &format!("digest-sync: {e}")),
            }
            return true;
        }
        #[cfg(feature = "state-digest")]
        if command == "rng-tape-load" {
            match self.as_console_in_overworld(|g| g.state_digest_tape_load()) {
                Ok(()) => log("INFO", "rng-tape done"),
                Err(e) => log("WARN", &format!("rng-tape: {e}")),
            }
            return true;
        }
        match command {
            // Horizon's own, unlike its tree entry also here without the supervisor, to say why it does nothing.
            "restart" => {
                let reply = self.schedule_restart(&rest.join(" "));
                self.console_reply(reply);
            }
            // Horizon's own, on the console only: opt-in server-side virtual operator (virtual_op.rs).
            // When disabled (or invoked without console state), preserve any mod-registered `vop` root.
            "vop" if state.as_ref().is_some_and(|s| s.virtual_operator.enabled) => {
                if let Some(state) = state {
                    self.console_vop(state, line);
                }
            }
            "vop" if self.native_commands.level("vop").is_none() => {
                if state.is_none() {
                    log("INFO", "vop runs from the console only");
                } else {
                    log(
                        "INFO",
                        "Virtual operator is disabled (set [virtual_operator] enabled = true in server.toml)",
                    );
                }
            }
            // Horizon's own, on the console only: a performance report (report.rs).
            "horizon-report" | "horizon-trace" => {
                let Some(state) = state else {
                    log(
                        "INFO",
                        "horizon-report and horizon-trace run from the console only",
                    );
                    return true;
                };
                let trace = command == "horizon-trace";
                let parsed = if trace {
                    report::parse_trace(&rest)
                } else {
                    report::parse(&rest)
                };
                match parsed {
                    Err(()) if trace => log(
                        "INFO",
                        &format!(
                            "horizon-trace [SECONDS | stop]: 1 to {} seconds, 30 by default",
                            report::MAX_SECONDS
                        ),
                    ),
                    Err(()) => log(
                        "INFO",
                        &format!(
                            "horizon-report [SECONDS | stop | status] [--no-samples] [--timeline]: 1 to {} seconds, 60 by default",
                            report::MAX_SECONDS
                        ),
                    ),
                    Ok(report::Command::Stop) if state.report.is_some() => {
                        log("INFO", "Stopping the performance report: writing it now");
                        self.finish_perf_capture(state, StopReason::Normal);
                    }
                    Ok(report::Command::Stop) => {
                        log("INFO", "No performance report is being recorded")
                    }
                    Ok(report::Command::Status) => match &state.report {
                        Some(recording) => log("INFO", &recording.status()),
                        None => log("INFO", "No performance report is being recorded"),
                    },
                    Ok(report::Command::Record {
                        seconds,
                        samples,
                        timeline,
                    }) if state.report.is_none() => {
                        self.record_report(
                            state,
                            &report::Plan {
                                seconds,
                                samples,
                                timeline,
                                file: None,
                                trigger: Trigger::Console,
                                sampler: Default::default(),
                            },
                        );
                        log(
                            "INFO",
                            &format!("Recording a performance report for {seconds} s (reports/)"),
                        );
                    }
                    Ok(report::Command::Record { .. }) => {
                        log("INFO", "A performance report is already being recorded")
                    }
                }
            }
            "ban-ip" if !rest.is_empty() => {
                self.console_ban_ip(lists, &rest);
            }
            "pardon-ip" if !rest.is_empty() => {
                let ip = rest[0].to_owned();
                if ip.parse::<std::net::IpAddr>().is_err() {
                    self.console_reply(Text::translate("commands.pardonip.invalid", &[]));
                    return true;
                }
                let removed = lists.lock().unwrap().ip_bans.remove(&ip);
                let key = if removed {
                    "commands.pardonip.success"
                } else {
                    "commands.pardonip.failed"
                };
                self.console_reply(Text::translate(key, &[lit(&ip)]));
            }
            "say" if !rest.is_empty() => {
                // SayCommand from the console: an unsigned system chat
                // message of type say_command, logged as not secure.
                let message = match self.console_say_message(line) {
                    Ok(message) => message,
                    Err(replies) => {
                        for text in replies {
                            self.console_reply(text);
                        }
                        return true;
                    }
                };
                // An RCON client's `say` is `[Rcon] message`, and its reply stays empty: the line is
                // the console's own log, not a message to the source.
                let name = if self.rcon_source { "Rcon" } else { "Server" };
                self.log_outside_rcon_reply("INFO", &format!("[Not Secure] [{name}] {message}"));
                if let Some(h) = &self.lan {
                    h.hub.say(name, &message);
                }
            }
            _ if !dispatch => return false,
            _ => self.console_run_line(line),
        }
        true
    }

    /// A console line the dedicated-only commands above did not take: the game's dispatcher, captured for the
    /// console.
    pub(in crate::game) fn console_run_line(&mut self, line: &str) {
        self.chat_capture = Some(Vec::new());
        self.regions.routed_away = false;
        // A command a native mod registered goes to the mods first,
        // looked up by the same first word `console_command` read.
        let ok = self.perform_native_console_command(line.trim())
            || self.as_console_in_overworld(|g| g.run_command(line));
        // A line of a secret root (`Command::secret_input`) the dispatcher refuses before it reaches
        // the mods (a tab for a space) fails with the typed text in its answer: logged as the mods'
        // own failure is, without it.
        if !ok
            && self.native_commands.secret(line)
            && let Some(captured) = self.chat_capture.as_mut()
        {
            captured.clear();
            captured.push(Text::literal(super::native_server::SECRET_INPUT_FAILED));
        }
        let lines = self.chat_capture.take().unwrap_or_default();
        let scattered = self.take_scattered();
        let routed = std::mem::take(&mut self.regions.routed_away);
        if scattered.is_empty() {
            // The dispatcher's `sendSuccess(..., true)` told the operators already
            // (`broadcast_to_admins`): the console only logs its lines.
            for text in lines {
                log("INFO", &format!("System chat: {}", text.plain()));
            }
        } else {
            // Also sent to other regions: told once they answered (`hold_console_scatter`).
            self.regions.console_scattered = Some((
                scattered,
                crate::game::region_tasks::Outcome {
                    ok: ok && !routed,
                    lines,
                    ..Default::default()
                },
            ));
        }
        // ServerPlayer.onEffectAdded and onEffectUpdated send an effect
        // the command gave as it was given: vanilla's console runs after
        // the players' tick (`DedicatedServer.tickConnection`), so the
        // next tick is the first to count it down. A player's own
        // commands sync theirs the same way (`run_guest_command`).
        if let Some(h) = self.lan.as_mut() {
            h.hub.sync_all_effects();
        }
    }

    /// `Commands::run_console_command`'s first half: `line` (no slash) as the dedicated console
    /// runs a command only it knows (`restart`, `horizon-report`, `say`, a single-name `kick`...),
    /// with the lines it answered, as plain text. None when `line` is not one of those, or no
    /// dedicated server is open: the game's dispatcher is then the caller's to ask. The
    /// operators are not told of what it did (`broadcast-console-to-ops` is not the mod's).
    pub(in crate::game) fn console_builtin_for_mod(&mut self, line: &str) -> Option<Vec<String>> {
        // The caller removed one leading slash; a second one is no console command, and
        // `console_builtin` would remove it too.
        if line.starts_with('/') {
            return None;
        }
        let lists = self.server_lists.clone()?;
        let outer = self.console_broadcast.replace(false);
        // A mod's line runs as the console's even inside an RCON line's handler.
        let outer_rcon = std::mem::replace(&mut self.rcon_source, false);
        // A captured mod command may have feedback pending in the chat capture: the built-in
        // runs with its own, and the outer one is put back after it, a panic included.
        let outer_chat = self.chat_capture.take();
        let mut taken = false;
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            capture_log(|| taken = self.console_builtin(None, &lists, line, false))
        }));
        self.console_broadcast = outer;
        self.rcon_source = outer_rcon;
        self.chat_capture = outer_chat;
        let lines = match ran {
            Ok(lines) => lines,
            Err(payload) => std::panic::resume_unwind(payload),
        };
        taken.then(|| {
            lines
                .into_iter()
                .map(|l| {
                    l.strip_prefix("System chat: ")
                        .map_or(l.clone(), str::to_owned)
                })
                .collect()
        })
    }

    /// The message of a console `say` line as `SayCommand` takes it: the line is parsed as the
    /// dispatcher parses a player's, so a bad selector fails the command (the error lines are the
    /// `Err`), and a good one becomes the names it selects.
    fn console_say_message(&mut self, line: &str) -> std::result::Result<String, Vec<Text>> {
        self.as_console_in_overworld(|g| {
            let dispatcher = g.ui.dispatcher.0.clone();
            let parse = dispatcher.parse(line, &g.ui.registries);
            match parse.executable() {
                Ok((ctx, _)) => match ctx.get("message") {
                    Some(horizon_client::command::Arg::Str(s)) => Ok(g.expand_selectors(s).plain()),
                    _ => Ok(line
                        .split_whitespace()
                        .skip(1)
                        .collect::<Vec<_>>()
                        .join(" ")),
                },
                Err(e) => {
                    g.chat_capture = Some(Vec::new());
                    g.syntax_failure(&e, line);
                    Err(g.chat_capture.take().unwrap_or_default())
                }
            }
        })
    }

    /// `DedicatedServer.setUsingWhitelist`: the flag, and `white-list` in
    /// server.properties.
    pub(super) fn set_using_whitelist(&mut self, lists: &Arc<Mutex<Lists>>, on: bool) {
        let changed = {
            let mut lists = lists.lock().unwrap();
            let changed = lists.use_whitelist != on;
            lists.use_whitelist = on;
            changed
        };
        self.store_property("white-list", on.to_string());
        if changed {
            self.native_whitelist_state_update(on);
        }
    }

    /// `DedicatedServer.setPlayerIdleTimeout`: update the live idle sweep and persist its minutes.
    pub(super) fn set_player_idle_timeout(&mut self, lists: &Arc<Mutex<Lists>>, minutes: i32) {
        lists.lock().unwrap().player_idle_timeout = minutes;
        self.regions
            .global
            .idle_minutes
            .store(minutes, std::sync::atomic::Ordering::Relaxed);
        self.store_property("player-idle-timeout", minutes.to_string());
    }

    /// `DedicatedServer.setMaxPlayers`: the live login limit, and `max-players` in
    /// server.properties.
    fn set_max_players(&mut self, state: &mut ServerState, max_players: usize) {
        state.max_players = max_players;
        if let Some(lan) = &self.lan {
            lan.hub.lan.shared.set_max_players(max_players);
        }
        self.store_property("max-players", max_players.to_string());
    }

    /// `DedicatedServer.setAcceptsTransfers`: whether a transfer's handshake is accepted from
    /// now on, and `accepts-transfers` in server.properties.
    fn set_accepts_transfers(&mut self, accept: bool) {
        if let Some(lan) = &self.lan {
            lan.hub.lan.shared.set_accepts_transfers(accept);
        }
        self.store_property("accepts-transfers", accept.to_string());
    }

    /// `DedicatedServer.setEnforceWhitelist`: the flag, and `enforce-whitelist` in
    /// server.properties.
    pub(super) fn set_enforce_whitelist(&mut self, lists: &Arc<Mutex<Lists>>, on: bool) {
        lists.lock().unwrap().enforce_whitelist = on;
        self.store_property("enforce-whitelist", on.to_string());
    }

    /// `DedicatedServer.setPauseWhenEmptySeconds`: the live pause timer, and
    /// `pause-when-empty-seconds` in server.properties.
    fn set_pause_when_empty_seconds(&mut self, state: &mut ServerState, seconds: i32) {
        state.pause_when_empty_seconds = seconds;
        self.store_property("pause-when-empty-seconds", seconds.to_string());
    }

    /// DedicatedServerSettings.update: change one key and store the file.
    pub(super) fn store_property(&mut self, key: &str, value: String) {
        let path = PathBuf::from("server.properties");
        let result = ServerProperties::from_file(&path, &mut SystemEntropy::default())
            .and_then(|p| p.update(key, value))
            .and_then(|p| p.store(&path).map_err(|e| e.to_string()));
        if let Err(e) = result {
            log(
                "WARN",
                &format!("Failed to save '{key}' in {}: {e}", path.display()),
            );
        }
    }

    /// MinecraftServer.kickUnlistedPlayers: with `enforce-whitelist` and the
    /// whitelist on, whoever is online and not on the whitelist file is
    /// disconnected (operators are not spared here).
    pub(super) fn kick_unlisted_players(&mut self, lists: &Arc<Mutex<Lists>>) {
        let unlisted: Vec<u128> = {
            let l = lists.lock().unwrap();
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            if !(l.enforce_whitelist && l.use_whitelist) {
                return;
            }
            let listed = |id: u128, name: &str| {
                l.listed_for_kick(&NameAndId {
                    id,
                    name: name.to_owned(),
                })
            };
            let mut unlisted: Vec<u128> = host
                .hub
                .guests
                .iter()
                .filter(|g| g.participates_online() && !listed(g.uuid, &g.name))
                .map(|g| g.uuid)
                .collect();
            // And those another region holds (`kick_uuid` sends the kick there).
            unlisted.extend(
                host.hub
                    .lan
                    .shared
                    .roster_others(|c| host.hub.guest(c).is_some())
                    .into_iter()
                    .filter(|e| !listed(e.uuid, e.info.name.as_deref().unwrap_or_default()))
                    .map(|e| e.uuid),
            );
            unlisted
        };
        for uuid in unlisted {
            self.kick_uuid(
                uuid,
                translatable("multiplayer.disconnect.not_whitelisted", &[]),
            );
        }
        // The players of the other regions are checked against the whitelist too.
        self.server_lists_changed();
    }

    /// Kicks the player `uuid` wherever the server holds them: here, or in the region that holds them, which a
    /// task asks at its next tick (region_players.rs).
    pub(super) fn kick_uuid(&mut self, uuid: u128, reason: Tag) {
        if !self.kick_uuid_here(uuid, reason.clone()) {
            self.kick_away(uuid, reason);
        }
    }

    /// Kicks the player `uuid` if this game holds them; whether it does.
    pub(super) fn kick_uuid_here(&mut self, uuid: u128, reason: Tag) -> bool {
        let conns: Vec<u32> = self.lan.as_ref().map_or_else(Vec::new, |h| {
            h.hub
                .guests
                .iter()
                .filter(|g| g.participates_online() && g.uuid == uuid)
                .map(|g| g.conn)
                .collect()
        });
        let found = !conns.is_empty();
        for conn in conns {
            self.kick_conn(conn, reason.clone());
        }
        found
    }

    /// The guests of this game a ban names now are sent away: the lists changed in another region or on the
    /// server's thread (`/ban`, `/ban-ip`, the management API), which reach every region (region_players.rs).
    pub(super) fn kick_banned_players(&mut self, lists: &Arc<Mutex<Lists>>) {
        let gone: Vec<(u128, Tag)> = {
            let l = lists.lock().unwrap();
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let entries = l.ip_bans.entries();
            host.hub
                .guests
                .iter()
                .filter(|g| g.participates_online())
                .filter_map(|g| {
                    let user = NameAndId {
                        id: g.uuid,
                        name: g.name.clone(),
                    };
                    if l.bans.contains(&user) {
                        return Some((g.uuid, translatable("multiplayer.disconnect.banned", &[])));
                    }
                    ip_ban_keys(entries.iter().map(|e| e.user.as_str()), g.address.ip())
                        .next()
                        .is_some()
                        .then(|| {
                            (
                                g.uuid,
                                translatable("multiplayer.disconnect.ip_banned", &[]),
                            )
                        })
                })
                .collect()
        };
        for (uuid, reason) in gone {
            self.kick_uuid_here(uuid, reason);
        }
    }

    /// Whether the player `uuid` is online in another hub than this game's (a region holds them).
    pub(super) fn away_player(&self, uuid: u128) -> bool {
        self.lan.as_ref().is_some_and(|h| {
            h.hub
                .lan
                .shared
                .roster_others(|c| h.hub.guest(c).is_some())
                .iter()
                .any(|e| e.uuid == uuid)
        })
    }

    /// `Hub::kick`, with the server's `kick` event recorded. Whether it started the guest's
    /// disconnect: false for a missing guest and one whose disconnect is already pending or who is hearing `player_leaving`.
    pub(super) fn kick_conn(&mut self, conn: u32, reason: Tag) -> bool {
        let Some(h) = self.lan.as_mut() else {
            return false;
        };
        if h.hub
            .guest(conn)
            .is_none_or(|g| g.disconnect_pending || g.leaving)
        {
            return false;
        }
        h.hub.kick(conn, reason);
        let Some(g) = h.hub.guest(conn) else {
            return false;
        };
        events::record(
            "kick",
            &g.name,
            g.uuid,
            serde_json::json!({ "reason": g.left_reason }),
        );
        true
    }

    /// MinecraftServer.stopServer: players saved and sent away, worlds saved.
    /// MinecraftServer.saveAllChunks, not silent: one line per level, in
    /// the server's level order.
    fn log_saved_levels(&self) {
        for dimension in [
            "minecraft:overworld",
            "minecraft:the_nether",
            "minecraft:the_end",
        ] {
            log(
                "INFO",
                &format!(
                    "Saving chunks for level 'ServerLevel[{}]'/{dimension}",
                    self.level.name
                ),
            );
        }
    }

    pub(super) fn stop_dedicated(&mut self, crashed: bool) -> Result<()> {
        use horizon_client::spans::startup;
        let _stop = startup::quiet_step("stop.total");
        // The close request starts before player and world saves.
        startup::quiet_time("stop.native_close", || {
            self.native_lifecycle.begin_close();
            self.native_configs_server_stop();
        });
        log("INFO", "Stopping server");
        // Each resident region stops on its own game, with none brought home: its players leave, are saved and
        // sent away there, and its part of the level is written (region_saves.rs). The leave, saves and kicks below
        // are for the players the server's own game holds.
        if !crashed {
            startup::quiet_time("stop.regions", || self.stop_regions());
        }
        let players_step = startup::quiet_step("stop.players");
        self.native_players_leaving();
        log("INFO", "Saving players");
        // PlayerList.removeAll and the shutdown kick, shared with the integrated stop: each
        // player leaves (the leave stat) and is saved, their file with the vehicle they alone
        // ride, then their records. A crash's too: the world is saved next, and no player
        // after it, so what a player takes along is in exactly one of the two. A player the
        // crash interrupted is unplaced and keeps their last file.
        self.remove_all_players(false);
        drop(players_step);
        self.lan_recorder_stop();
        log("INFO", "Saving worlds");
        let save = self.save.clone();
        // Held past the hub, which the save drops before the regions' last writes: the ledger is
        // marked clean only after those, when the stop isn't a crash's. Every other end (a panic,
        // a failed save) leaves it as after a crash, so the next start checks the world again.
        let provenance = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.provenance_sink());
        let result = startup::quiet_time("stop.worlds", || self.finish_server_save(crashed));
        if result.is_ok() && save.storage_failure().is_none() {
            startup::quiet_time("stop.log_levels", || self.log_saved_levels());
            if !crashed && let Some(sink) = provenance {
                // A player whose latest file didn't land (in an autosave, at logout or now) has
                // an older file than the ledger knows: the next start checks the world again.
                if self.player_autosaves.unsaved_players() {
                    log(
                        "WARN",
                        "Horizon antidupe: a player's file is not saved, so the ledger is not marked clean; the next start checks the world as after a crash",
                    );
                } else {
                    startup::quiet_time("stop.ledger_mark", || {
                        sink.flush(horizon_core::provenance::Flush::Shutdown)
                    });
                }
            }
        }
        result
    }
}

/// `tools/test_dedicated_crash_save.py`'s fixture: with `HORIZON_CRASH_FIXTURE` naming `point`
/// (`guest`: during a placed guest's turn, `hub`: in the network tick, with the hub out of the
/// game and a player in, `resume`: as the packets resume after a raw message, the hub out too,
/// `leave`: as a guest's turn ends, before their state is back in their record),
/// the tick panics there, once, as a crash does, to see what crash teardown keeps. `point*2`
/// panics there again in the teardown: a double fault. With `HORIZON_CRASH_FIXTURE_AFTER`, only
/// once that file exists.
/// `armed` is asked only when the variable names `point`, so the tick pays one
/// load of a `OnceLock` without it.
pub(super) fn crash_fixture(point: &str, armed: impl FnOnce() -> bool) {
    #[cfg(test)]
    if TEST_CRASH_FIXTURE.with(|fixture| {
        fixture
            .get()
            .is_some_and(|(name, n)| name == point && n > 0)
    }) {
        if armed() {
            TEST_CRASH_FIXTURE.with(|fixture| {
                fixture.set(fixture.get().map(|(name, n)| (name, n - 1)));
            });
            panic!("crash fixture at {point}");
        }
        return;
    }
    #[cfg(test)]
    {
        let mut any = TEST_CRASH_FIXTURE_ANY_THREAD.lock().unwrap();
        if let Some((name, n)) = *any
            && name == point
            && n > 0
        {
            if armed() {
                *any = Some((name, n - 1));
                drop(any);
                panic!("crash fixture at {point}");
            }
            return;
        }
    }
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    type Fixture = (String, AtomicU32, Option<std::path::PathBuf>);
    static FIXTURE: std::sync::OnceLock<Option<Fixture>> = std::sync::OnceLock::new();
    let fixture = FIXTURE.get_or_init(|| {
        let value = std::env::var("HORIZON_CRASH_FIXTURE").ok()?;
        let (name, times) = value.split_once('*').unwrap_or((&value, "1"));
        // Armed only once this file exists: a test changes what it checks first.
        let after = std::env::var_os("HORIZON_CRASH_FIXTURE_AFTER").map(Into::into);
        Some((
            name.to_owned(),
            AtomicU32::new(times.parse().unwrap_or(1)),
            after,
        ))
    });
    if let Some((name, left, after)) = fixture
        && name == point
        && after.as_ref().is_none_or(|file| file.exists())
        && armed()
        && left
            .try_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .is_ok()
    {
        panic!("crash fixture at {point}");
    }
}

#[cfg(test)]
thread_local! {
    /// `crash_fixture` for a test, on its own thread: the point and how many times it panics.
    pub(in crate::game) static TEST_CRASH_FIXTURE: std::cell::Cell<Option<(&'static str, u32)>> =
        const { std::cell::Cell::new(None) };
}

/// `TEST_CRASH_FIXTURE` on every thread, the integrated server's too: only for a test that runs
/// in a process of its own (`run_fresh_cases`).
#[cfg(test)]
pub(in crate::game) static TEST_CRASH_FIXTURE_ANY_THREAD: std::sync::Mutex<
    Option<(&'static str, u32)>,
> = std::sync::Mutex::new(None);

/// The text of a panic payload (`panic!("..")` is a `&str`, a formatted one a `String`).
pub(super) fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned())
}

/// The width and height of a PNG (its IHDR chunk).
fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    Some((w, h))
}

/// The level a console command runs in when `active` is in place: always
/// the overworld (`MinecraftServer.createCommandSourceStack` uses
/// `overworld()`), so None when it already is.
fn console_level(active: super::Dim) -> Option<super::Dim> {
    (active != super::Dim::Overworld).then_some(super::Dim::Overworld)
}

impl Game<'_> {
    pub(super) fn stop_after_crash(&mut self, message: &str) -> Result<()> {
        self.stop_ledger().begin();
        // Single player's server thread (`integrated.rs`) has no console: it logs to the game's log.
        let integrated = self.serving.is_some();
        let warn = |message: &str| {
            if integrated {
                log::warn!("Horizon: {message}");
            } else {
                log("WARN", message);
            }
        };
        if integrated {
            // `message` already says whether the tick panicked or failed.
            log::error!("Horizon: {message}");
        } else {
            log("ERROR", &format!("The server thread panicked: {message}"));
        }
        if let Some(warning) = self.keep_interrupted_players() {
            warn(warning);
        }
        if integrated {
            // `IntegratedServer.stopServer`'s steps; `save_guest` skips the guest unplaced above.
            return self.stop_integrated(true);
        }
        // A dedicated crash's stop is `stop_dedicated`'s: the players leave and are
        // saved before the world, the recorder stops, `finish_server_save` saves,
        // flushes, closes the sharing and releases the session lock, and the ledger
        // stays unmarked (crashed). Its save error, if any, stands; otherwise the
        // crash is the error, as before.
        match self.stop_dedicated(true) {
            Ok(()) => Err(format!("the server thread panicked: {message}").into()),
            Err(error) => Err(error),
        }
    }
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

/// `server-ip` as the address to listen on: empty means every address, a
/// literal is itself, and a name resolves as vanilla's `InetAddress.getByName`
/// does (so `localhost` is loopback). A name that resolves to nothing is an
/// error: vanilla fails the start rather than listening everywhere.
fn bind_address(server_ip: &str) -> std::result::Result<Option<std::net::IpAddr>, String> {
    use std::net::ToSocketAddrs;
    if server_ip.is_empty() {
        return Ok(None);
    }
    if let Ok(ip) = server_ip.parse() {
        return Ok(Some(ip));
    }
    let addresses = (server_ip, 0)
        .to_socket_addrs()
        .map_err(|e| format!("server-ip {server_ip:?}: {e}"))?;
    preferred_address(addresses)
        .map(Some)
        .ok_or_else(|| format!("server-ip {server_ip:?}: no address"))
}

/// The address vanilla would pick from a name's resolved addresses: Java's
/// `InetAddress.getByName` prefers IPv4 (`java.net.preferIPv6Addresses` defaults
/// to false), so a `localhost` that resolves to `[::1, 127.0.0.1]` is `127.0.0.1`
/// there and clients that dial it first still reach the server.
fn preferred_address(
    addresses: impl Iterator<Item = std::net::SocketAddr>,
) -> Option<std::net::IpAddr> {
    let mut addresses: Vec<std::net::SocketAddr> = addresses.collect();
    addresses.sort_by_key(std::net::SocketAddr::is_ipv6);
    addresses.first().map(|address| address.ip())
}

#[cfg(test)]
mod tests {
    use super::{
        BanEntry, BanList, Lists, NameAndId, chat_filter_warning, removed_moderation_warning,
    };
    use horizon_server_files::duration::now_millis;
    use std::time::{Duration, Instant};

    /// A new world's data is read early, unless packs wait in its folder for the world's making to
    /// choose from.
    #[test]
    fn a_new_worlds_waiting_packs_are_not_read_early() {
        let world = std::env::temp_dir().join(format!("horizon-new-world-{}", std::process::id()));
        let packs = world.join("datapacks");
        assert!(super::preloadable_world(&world));
        std::fs::create_dir_all(&packs).unwrap();
        assert!(super::preloadable_world(&world));
        std::fs::write(packs.join("pack.zip"), b"").unwrap();
        assert!(!super::preloadable_world(&world));
        std::fs::write(world.join("level.dat"), b"").unwrap();
        assert!(super::preloadable_world(&world), "the world's own choice");
        std::fs::remove_dir_all(&world).unwrap();
    }

    /// A cache-miss legacy owner name on an offline-mode dedicated server:
    /// vanilla's `lookupGameProfile` asks the profile service in both modes,
    /// and only a name nobody answers for takes the offline player of the
    /// lower-cased name (`CachedUserNameToIdResolver.get` lower-cases first),
    /// cached under that name. A profile the services do answer with wins
    /// even offline, and on an online-mode server an unanswered name is
    /// nobody.
    #[test]
    fn a_legacy_owner_name_on_an_offline_dedicated_server_converts_to_the_lowercased_offline_player()
     {
        let dir = std::env::temp_dir().join(format!(
            "horizon-legacy-owner-offline-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut cache, _warnings) = super::UserCache::load(dir.join("usercache.json"));
        cache.resolve_offline_users = true;
        let id = super::legacy_mob_owner_uuid_with(&mut cache, "Alex", |_| None)
            .expect("an offline-mode server resolves a legacy owner name")
            .id;
        assert_eq!(id, horizon_protocol::crypto::offline_uuid("alex"));
        assert_ne!(id, horizon_protocol::crypto::offline_uuid("Alex"));
        let cached = cache
            .find_by_name("ALEX")
            .expect("the resolved offline player is cached");
        assert_eq!(cached.id, id);
        assert_eq!(cached.name, "alex");
        // The services answer: their profile, cached, not the offline one.
        cache.resolve_offline_users = true;
        let profile = super::NameAndId {
            id: 0x069a79f444e94726a5befca90e38aaf5,
            name: "Steve".to_owned(),
        };
        let found = super::legacy_mob_owner_uuid_with(&mut cache, "Steve", |lower| {
            assert_eq!(lower, "steve");
            Some(profile.clone())
        })
        .expect("an answered name resolves offline too");
        assert_eq!(found.id, profile.id);
        assert_eq!(cache.find_by_name("steve").unwrap().id, profile.id);
        // Online mode, nobody answers: nobody, and nothing cached.
        cache.resolve_offline_users = false;
        assert!(super::legacy_mob_owner_uuid_with(&mut cache, "NobodyHere", |_| None).is_none());
        assert!(cache.find_by_name("nobodyhere").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The integrated server's user cache answers a legacy owner name
    /// (`convertMobOwnerIfNecessary`'s cache check) over the
    /// usercache.json loaded at world open: a live entry, in any case.
    /// An expired entry or an unknown name misses, and single player
    /// then takes its offline branch.
    #[test]
    fn a_legacy_owner_name_in_the_user_cache_converts_to_the_cached_uuid() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-legacy-owner-usercache-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("usercache.json"),
            r#"[{"uuid":"61699b2e-d327-4a01-9f1e-0ea8c3f06bc6","name":"CachedOwner","expiresOn":"2099-01-01 00:00:00 +0000"},
                {"uuid":"853c80ef-3c37-49fd-aa49-938b674adae6","name":"ExpiredOwner","expiresOn":"2000-01-01 00:00:00 +0000"}]"#,
        )
        .unwrap();
        let (cache, warnings) = super::UserCache::load(dir.join("usercache.json"));
        assert!(warnings.is_empty(), "{warnings:?}");
        let cached = 0x6169_9b2e_d327_4a01_9f1e_0ea8_c3f0_6bc6u128;
        for owner in ["CachedOwner", "cachedowner", "CACHEDOWNER"] {
            assert_eq!(
                super::user_cache_legacy_owner_uuid_in(&cache, owner),
                Some(cached),
                "{owner}"
            );
        }
        assert_eq!(
            super::user_cache_legacy_owner_uuid_in(&cache, "ExpiredOwner"),
            None
        );
        assert_eq!(
            super::user_cache_legacy_owner_uuid_in(&cache, "NobodyHere"),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `server-ip` is resolved like vanilla's `InetAddress.getByName`: a name
    /// binds the address it names instead of silently listening everywhere.
    #[test]
    fn a_named_bind_address_is_resolved_not_ignored() {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        assert_eq!(super::bind_address(""), Ok(None), "every address");
        assert_eq!(
            super::bind_address("127.0.0.1"),
            Ok(Some(IpAddr::V4(Ipv4Addr::LOCALHOST)))
        );
        assert_eq!(
            super::bind_address("::1"),
            Ok(Some(IpAddr::V6(Ipv6Addr::LOCALHOST)))
        );
        let named = super::bind_address("localhost").expect("localhost resolves");
        assert!(
            named.is_some_and(|ip| ip.is_loopback()),
            "localhost is loopback, not every address: {named:?}"
        );
        // Java prefers IPv4 among a name's addresses; so does the pick.
        use std::net::{SocketAddr, SocketAddrV6};
        let v6 = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0));
        let v4 = SocketAddr::V4(std::net::SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        assert_eq!(
            super::preferred_address(vec![v6, v4].into_iter()),
            Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            "an IPv6-first resolver still binds IPv4, as vanilla does"
        );
        assert_eq!(
            super::preferred_address(vec![v6].into_iter()),
            Some(IpAddr::V6(Ipv6Addr::LOCALHOST))
        );
    }

    /// `[antidupe]` enabled but unable to run stops the start with the reason, where it used to
    /// log one line and run without anti-dupe; off stays off, and on says its mode and tracking.
    #[test]
    fn antidupe_that_cannot_run_stops_the_start() {
        use horizon_core::provenance::Loaded;
        let broken = "[antidupe]\nenabled = true\nhistory_keep_days = 14\n";
        let err = super::provenance_from(
            broken,
            Loaded::Error("unknown field `history_keep_days`".into()),
        )
        .err()
        .expect("a broken [antidupe] stops the start");
        assert!(err.contains("history_keep_days"), "{err}");
        assert!(err.contains("enabled = false"), "{err}");
        let err = super::provenance_from("[antidupe]\nenabled = true\n", Loaded::MissingLoader)
            .err()
            .expect("no loader stops the start");
        assert!(err.contains("no loader"), "{err}");
        assert!(matches!(
            super::provenance_from("[antidupe]\nenabled = false\n", Loaded::Disabled),
            Ok(None)
        ));
        assert!(matches!(
            super::provenance_from("", Loaded::MissingLoader),
            Ok(None)
        ));
        assert_eq!(
            super::antidupe_summary(
                "[antidupe]\nenabled = true\nmode = 'alert'\ntrack = 'valuables'\n"
            ),
            "mode=alert, track=valuables"
        );
        assert_eq!(
            super::antidupe_summary("[antidupe]\nenabled = true\n"),
            "mode=alert, track=unstackable"
        );
    }

    /// A server.toml that can't be read stops the start, where it used to read as no file and
    /// leave anti-dupe off; only a missing file does that.
    #[test]
    fn an_unreadable_server_toml_stops_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("world");
        let missing = dir.path().join("missing.toml");
        assert!(matches!(
            super::load_provenance_from(&missing, &world),
            Ok(None)
        ));
        // Not UTF-8: the read fails with InvalidData.
        let garbled = dir.path().join("garbled.toml");
        std::fs::write(&garbled, b"[antidupe]\nenabled = true\n\xff\xfe\n").unwrap();
        // A folder where the file goes: the read fails, whoever runs the test (root reads any file).
        let folder = dir.path().join("folder.toml");
        std::fs::create_dir(&folder).unwrap();
        for file in [garbled, folder] {
            let err = super::load_provenance_from(&file, &world)
                .err()
                .unwrap_or_else(|| panic!("{} was read as no file", file.display()))
                .to_string();
            assert!(err.contains("can't read"), "{err}");
            assert!(!world.join("horizon-antidupe").exists(), "no ledger opened");
        }
    }

    /// Until the chat_guard mod is installed, every start says that chat is not filtered, with
    /// or without `[chat_filter]`; once it is, nothing is said.
    #[test]
    fn a_server_without_chat_guard_is_told_at_each_start() {
        let none = |_: &str| false;
        for toml in ["", "[chat_filter]\nenabled = true\n"] {
            let warning = chat_filter_warning(toml, none).expect("warned");
            assert!(warning.contains("chat_guard"), "{warning}");
        }
        let guard = |id: &str| id == "chat_guard";
        assert_eq!(chat_filter_warning("", guard), None);
        assert_eq!(chat_filter_warning("[chat_filter]\n", guard), None);
    }

    /// A server that never wants a filter turns the warning off with `[chat_filter] enabled =
    /// false`, and the warning says so.
    #[test]
    fn a_server_that_turned_the_filter_off_is_not_told() {
        let none = |_: &str| false;
        assert_eq!(
            chat_filter_warning("[chat_filter]\nenabled = false\n", none),
            None
        );
        let warning = chat_filter_warning("", none).expect("warned");
        assert!(warning.contains("enabled = false"), "{warning}");
    }

    /// The warning's way to silence it says what else `enabled = false` turns off: the word list
    /// `text_allowed` answers from.
    #[test]
    fn the_silence_clause_says_the_word_list_goes_too() {
        let warning = super::chat_filter_warning("", |_: &str| false).expect("warned");
        assert!(
            warning.contains("silences this and turns that list off too"),
            "{warning}"
        );
    }

    /// Only a chat_guard the server runs silences the warning. Its package stays in the server's
    /// package list when it is switched off or did not start, and that leaves the warning.
    #[test]
    fn a_chat_guard_that_did_not_start_still_warns() {
        use super::running;
        use mod_api::{Flow, Hooks, ServerChatEvent, ServerHost};
        struct Guard;
        #[mod_api::__subscriptions]
        impl Hooks for Guard {
            fn server_chat(&self, _: &mut dyn ServerHost, _: &mut ServerChatEvent<'_>) -> Flow {
                Flow::Continue
            }
        }
        mod_platform::__private::with_test_packages(&["chat_guard"], || {
            let mods: mod_api::Mods =
                vec![mod_api::ModEntry::new("chat_guard", Box::new(Guard))].into();
            mod_platform::testing::with_mods(mods, || {
                assert!(running("chat_guard"), "a started chat_guard counts");
                assert_eq!(chat_filter_warning("", running), None);
                mod_api::__private::set_mod_enabled("chat_guard", false);
                assert!(
                    !running("chat_guard"),
                    "a chat_guard switched off does not, though its package is there"
                );
                assert!(chat_filter_warning("", running).is_some());
            });
            // The package with no mod that started from it.
            mod_platform::testing::with_mods(Vec::new().into(), || {
                assert!(
                    !running("chat_guard"),
                    "a chat_guard that did not start does not, though its package is there"
                );
                assert!(chat_filter_warning("", running).is_some());
            });
        });
    }

    #[test]
    fn streaming_radius_follows_render_distance_on_integrated_and_populated_servers() {
        assert_eq!(super::streaming_radius(true, false, 56), -1);
        assert_eq!(super::streaming_radius(true, true, 56), 56);
        assert_eq!(super::streaming_radius(false, true, 128), 128);
        assert_eq!(super::streaming_radius(false, true, 56), 56);
        assert_eq!(super::streaming_radius(false, false, 56), 56);
    }

    #[test]
    fn entering_unpopulated_dimension_keeps_dedicated_streaming_radius_disabled_with_overworld_guests()
     {
        let (mut hub, _rx_near, _rx_far) =
            crate::game::lan_particles::tests::test_hub("ded-radius", Vec::new(), None);
        let radius_for = |hub: &horizon_client::lan::hub::Hub| {
            let has_guest = hub
                .loading_chunks(|g| crate::game::game_mode::loads_chunks(true, g.spectator()))
                .next()
                .is_some();
            super::streaming_radius(true, has_guest, 12)
        };
        // Guests are in the Overworld, so Overworld streams at render_distance.
        assert_eq!(radius_for(&hub), 12);
        // Once enter_level switches the hub to an unpopulated dimension before apply_settings(),
        // loading_chunks finds no guests in the Nether and keeps radius disabled (-1).
        hub.set_dimension("minecraft:the_nether");
        assert_eq!(radius_for(&hub), -1);
        // Returning to the Overworld restores the populated radius.
        hub.set_dimension("minecraft:overworld");
        assert_eq!(radius_for(&hub), 12);
    }

    #[test]
    #[ignore = "daily"]
    fn integrated_server_streaming_radius_follows_view_distance_changes() {
        use crate::game::execution_role::ExecutionRole;
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.options.dedicated = None;
        game.options.execution_role = ExecutionRole::IntegratedServer;

        for radius in [32, 8, 16] {
            game.settings.render_distance = radius;
            game.update_dedicated_streaming();
            assert_eq!(game.streaming.radius, radius);
        }
    }
    #[test]
    #[ignore = "daily"]
    fn broadcast_console_destination_follows_role_not_launch_marker() {
        use crate::game::execution_role::ExecutionRole;
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.options.dedicated = Some(Vec::new());
        for (role, expected) in [
            (
                ExecutionRole::DedicatedServer,
                vec!["destination probe".to_owned()],
            ),
            (ExecutionRole::IntegratedServer, Vec::new()),
            (ExecutionRole::Client, Vec::new()),
        ] {
            game.options.execution_role = role;
            let lines = capture_log(|| {
                game.native_broadcast(horizon_client::text::Text::literal("destination probe"))
            });
            assert_eq!(lines, expected, "{role:?}");
        }
    }

    use super::{
        Options, StartupControl, capture_log, log, log_from, overload_warning, panic_message,
        parse_whitelist_bypass,
    };
    use std::{
        fs,
        io::{self, BufRead, BufReader, Read, Write},
        process::{Command, Stdio},
        time::{SystemTime, UNIX_EPOCH},
    };

    /// An emergency save waits for the server's run to save and give up on the
    /// timeout; on the server thread itself it returns at once, as the tick
    /// loop's own handler saves there. Mirrors `world/integrated.rs`'s
    /// `emergency_save_waits_for_finished_and_times_out`.
    #[test]
    fn an_emergency_save_waits_for_the_run_and_gives_up_at_the_timeout() {
        use super::{EmergencyStop, Finished};
        use std::sync::atomic::Ordering;

        // A run that saves when it is asked to: the guard marks it finished as
        // the server's teardown does on its way out.
        let emergency = std::sync::Arc::new(EmergencyStop::default());
        let server = {
            let emergency = emergency.clone();
            std::thread::spawn(move || {
                let _finished = Finished(emergency.clone());
                while !emergency.stop.load(Ordering::Relaxed) {
                    std::thread::yield_now();
                }
            })
        };
        let id = server.thread().id();
        emergency.server.set(id).unwrap();
        assert!(emergency.request_and_wait(Duration::from_secs(2)));
        assert!(emergency.finished.load(Ordering::Acquire));
        assert!(emergency.stop.load(Ordering::Relaxed));
        server.join().unwrap();
        // A run that already ended needs nothing, and asks for no stop.
        let over = EmergencyStop::default();
        over.finished.store(true, Ordering::Release);
        assert!(over.request_and_wait(Duration::ZERO));
        assert!(!over.stop.load(Ordering::Relaxed));
        // A run that does not finish in time: bounded, and the stop is still asked.
        let stuck = EmergencyStop::default();
        stuck.server.set(id).unwrap();
        let started = Instant::now();
        assert!(!stuck.request_and_wait(Duration::from_millis(20)));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(stuck.stop.load(Ordering::Relaxed));
        // On the server thread's own panic the tick loop saves: no wait, no stop.
        let own = EmergencyStop::default();
        own.server.set(std::thread::current().id()).unwrap();
        assert!(own.request_and_wait(Duration::ZERO));
        assert!(!own.stop.load(Ordering::Relaxed));
    }

    /// Run a failed upgrade after the supervisor's last startup poll and exercise the real drop
    /// path while management fetches its final event.
    #[test]
    fn upgrade_world_failure_is_served_during_startup_shutdown_handoff() {
        let _event_serial = super::events::TEST_SERIAL
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("control.sock");
        let server = super::control::Server::start(&path).unwrap();
        let startup = StartupControl::start(server).unwrap();
        let mut client = horizon_client::control::connect(&path).unwrap();
        client
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(client.try_clone().unwrap());

        let cursor = super::events::since(u64::MAX)["next"].as_u64().unwrap();
        let request = format!("server-events {cursor}");
        writeln!(client, "{request}").unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let before_failure: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert!(
            !before_failure["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["type"] == "world_upgrade_failed")
        );

        let world = temp.path().join("old-world");
        horizon_client::save::write_dat(
            &world.join("level.dat"),
            horizon_core::nbt::Tag::compound([(
                "Data",
                horizon_core::nbt::Tag::compound([
                    ("version", horizon_core::nbt::Tag::Int(19133)),
                    ("DataVersion", horizon_core::nbt::Tag::Int(4899)),
                ]),
            )]),
        )
        .unwrap();
        let broken_region = world.join("dimensions/minecraft/overworld/region/broken.mca");
        fs::create_dir_all(broken_region.parent().unwrap()).unwrap();
        fs::write(&broken_region, b"x").unwrap();

        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.execution_role = crate::game::execution_role::ExecutionRole::DedicatedServer;
        assert!(
            crate::game::world_loading::upgrade_world(
                &world,
                &options,
                &horizon_world::datafix::progress::UpgradeProgress::new(),
            )
            .is_err()
        );
        let finishing = std::thread::spawn(move || drop(startup));

        line.clear();
        writeln!(client, "{request}").unwrap();
        reader.read_line(&mut line).unwrap();
        let during_shutdown: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert!(
            during_shutdown["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| {
                    event["type"] == "world_upgrade_failed"
                        && event["reason"] == "World upgrade failed"
                }),
            "late failure event missing from {during_shutdown}"
        );

        finishing.join().unwrap();
        drop(reader);
        drop(client);
    }

    /// `banned-ips.json` holds addresses as text: one written by vanilla spells `::1` as Java does
    /// (`0:0:0:0:0:0:0:1`), and an IPv4 player may arrive in its `::ffff:` form. The same address bans
    /// whatever its spelling; other addresses and keys that are no address do not.
    #[test]
    fn an_ip_ban_matches_the_address_not_its_spelling() {
        let keys = [
            "203.0.113.7",
            "0:0:0:0:0:0:0:1",
            "::ffff:198.51.100.2",
            "not an address",
        ];
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        let ip_ban_key = |keys: [&'static str; 4], ip| super::ip_ban_keys(keys, ip).next();
        assert_eq!(ip_ban_key(keys, ip("203.0.113.7")), Some("203.0.113.7"));
        assert_eq!(
            ip_ban_key(keys, ip("::ffff:203.0.113.7")),
            Some("203.0.113.7")
        );
        assert_eq!(ip_ban_key(keys, ip("::1")), Some("0:0:0:0:0:0:0:1"));
        assert_eq!(
            ip_ban_key(keys, ip("198.51.100.2")),
            Some("::ffff:198.51.100.2")
        );
        assert_eq!(ip_ban_key(keys, ip("203.0.113.8")), None);
        assert_eq!(ip_ban_key(keys, ip("::2")), None);
    }

    /// `/restart` without `horizon-server` refuses and stops nothing; with it, it asks the server loop to end.
    #[test]
    fn restart_without_a_supervisor_does_nothing_and_says_why() {
        let mut stop = false;
        let reply = super::request_restart(false, &mut stop);
        assert!(!stop);
        assert!(!super::super::exit_code::restart_requested());
        assert_eq!(
            reply.translation_key(),
            Some("horizon.commands.restart.unsupervised")
        );
        let reply = super::request_restart(true, &mut stop);
        assert!(stop);
        assert_eq!(
            reply.translation_key(),
            Some("horizon.commands.restart.restarting")
        );
    }

    /// A capture inside another keeps its own lines and leaves the outer one as it was.
    #[test]
    fn a_nested_log_capture_leaves_the_outer_one_unchanged() {
        let mut inner = Vec::new();
        let outer = capture_log(|| {
            log("INFO", "outer before");
            inner = capture_log(|| log("INFO", "inner"));
            log("INFO", "outer after");
        });
        assert_eq!(inner, ["inner"]);
        assert_eq!(outer, ["outer before", "outer after"]);
    }

    /// A console line runs in the overworld even after a server tick left the nether in place.
    #[test]
    fn console_commands_run_in_the_overworld() {
        use super::super::Dim;
        assert_eq!(super::console_level(Dim::Nether), Some(Dim::Overworld));
        assert_eq!(super::console_level(Dim::End), Some(Dim::Overworld));
        assert_eq!(super::console_level(Dim::Overworld), None);
    }

    /// `BanIpCommands.banIp`: the info line names the affected players, one or several, and is
    /// absent when no one is affected.
    #[test]
    fn ban_ip_info_names_the_affected_players() {
        let args = |t: &super::Text| {
            let c = t.component();
            c["with"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.to_string())
                .collect::<Vec<_>>()
        };
        assert!(super::ban_ip_info(&[]).is_none());
        let name = |n| super::Text::literal(n).with_color(horizon_client::text::RED);
        let one = super::ban_ip_info(&[name("Alex")]).unwrap();
        assert_eq!(one.translation_key(), Some("commands.banip.info"));
        let a = args(&one);
        assert!(a[0].contains('1') && a[1].contains("Alex"), "{a:?}");
        let two = super::ban_ip_info(&[name("Alex"), name("Steve")]).unwrap();
        let a = args(&two);
        assert!(a[0].contains('2'), "{a:?}");
        assert!(
            a[1].contains("Alex") && a[1].contains(", ") && a[1].contains("Steve"),
            "{a:?}"
        );
    }

    /// The streaming centre goes from one player to another, or to the spawn, without anybody
    /// moving: only a player's own jump grows the ticket map.
    #[test]
    #[ignore = "daily"]
    fn the_ticket_map_grows_with_a_players_jump_not_with_the_streaming_centre() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let mut tick = |conn, x: f64, dimension: &str| {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(conn, |guest| {
                    guest.position[0] = x;
                    guest.dimension = dimension.into();
                })
                .unwrap();
                game.update_dedicated_streaming();
                (game.streaming.center.0, game.streaming.ticket_slots())
            };
            assert_eq!(tick(12, 8.0, "minecraft:overworld"), (0, 8192));
            assert_eq!(tick(13, 16_008.0, "minecraft:overworld"), (0, 8192));
            assert_eq!(tick(12, 8.0, "minecraft:the_nether"), (1000, 8192));
            assert_eq!(tick(12, 32_008.0, "minecraft:overworld").1, 8192);
            assert_eq!(tick(13, 8.0, "minecraft:overworld").1, 16_384);
        });
    }

    /// The tickets stay where a teleport left from until the client confirms it.
    #[test]
    #[ignore = "daily"]
    fn a_teleport_moves_the_tickets_once_it_is_confirmed() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let mut tick = |x: f64, held: Option<(i32, i32)>| {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                for conn in [12, 13] {
                    hub.update_guest(conn, |guest| {
                        guest.position[0] = x;
                        guest.held_ticket_chunk = held;
                    })
                    .unwrap();
                }
                game.update_dedicated_streaming();
                (game.streaming.center.0, game.streaming.ticket_slots())
            };
            assert_eq!(tick(8.0, None), (0, 8192));
            assert_eq!(tick(16_008.0, Some((0, 0))), (1000, 8192));
            assert_eq!(tick(8.0, Some((0, 0))), (0, 8192));
            assert_eq!(tick(16_008.0, Some((0, 0))), (1000, 8192));
            assert_eq!(tick(16_008.0, None), (1000, 16_384));
        });
    }

    /// Nothing ticks a level its last player left, which still has to notice that they are gone.
    #[test]
    #[ignore = "daily"]
    fn coming_back_to_an_empty_level_does_not_grow_its_ticket_map() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let mut tick = |x: f64, dimension: &str| {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                for conn in [12, 13] {
                    hub.update_guest(conn, |guest| {
                        guest.position[0] = x;
                        guest.dimension = dimension.into();
                    })
                    .unwrap();
                }
                game.tick_server(false).unwrap();
                game.enter_level(crate::game::Dim::Overworld).unwrap();
                game.streaming.ticket_slots()
            };
            assert_eq!(tick(8.0, "minecraft:overworld"), 8192);
            assert_eq!(tick(8.0, "minecraft:the_nether"), 8192);
            assert_eq!(tick(16_008.0, "minecraft:overworld"), 8192);
            assert_eq!(tick(8.0, "minecraft:overworld"), 16_384);
        });
    }

    /// Players sent out of a level after its turn and back before its next one never left it, though
    /// it is not ticked meanwhile: the two areas around them do not count as gone.
    #[test]
    #[ignore = "daily"]
    fn players_back_before_a_levels_turn_do_not_grow_its_ticket_map() {
        use crate::game::{Dim, server_travel::LevelTeleport};
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let place = |game: &mut crate::game::Game<'_>, conn, dimension: &str, x| {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(conn, |guest| {
                    guest.position[0] = x;
                    guest.dimension = dimension.into();
                })
                .unwrap();
            };
            let tick = |game: &mut crate::game::Game<'_>| {
                game.tick_server(false).unwrap();
                game.enter_level(Dim::Nether).unwrap();
                game.streaming.ticket_slots()
            };
            // One after the other, so that joining does not grow the map.
            for (conn, x) in [(12, 8.0), (13, 16_008.0)] {
                place(game, conn, "minecraft:the_nether", x);
                assert_eq!(tick(game), 8192);
            }
            for (conn, x) in [(12, 8.0), (13, 16_008.0)] {
                place(game, conn, "minecraft:overworld", x);
                game.level_teleports.push(LevelTeleport {
                    conn,
                    dim: Dim::Nether,
                    from: None,
                    at: [x, 70.0, 8.0],
                    rotation: None,
                    vehicle: None,
                    hurt: None,
                });
            }
            assert_eq!(tick(game), 8192, "sent back in the Overworld's turn");
            assert!(game.level_has_players(Dim::Nether));
            assert_eq!(tick(game), 8192);
        });
    }

    /// Two players apart in a level leave it, come back together in an earlier level's turn, and are
    /// gone again before it is ticked. Its own turn saw them together: then one area goes, not two.
    #[test]
    #[ignore = "daily"]
    fn a_visit_between_a_levels_ticks_counts_at_its_turn() {
        use crate::game::{Dim, server_travel::LevelTeleport};
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let place = |game: &mut crate::game::Game<'_>, conn, dimension: &str, x| {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(conn, |guest| {
                    guest.position[0] = x;
                    guest.dimension = dimension.into();
                })
                .unwrap();
            };
            let tick = |game: &mut crate::game::Game<'_>| {
                game.tick_server(false).unwrap();
                game.enter_level(Dim::Nether).unwrap();
                game.streaming.ticket_slots()
            };
            for (conn, x) in [(12, 8.0), (13, 648.0)] {
                place(game, conn, "minecraft:the_nether", x);
                assert_eq!(tick(game), 8192);
            }
            for conn in [12, 13] {
                place(game, conn, "minecraft:overworld", 8.0);
                game.level_teleports.push(LevelTeleport {
                    conn,
                    dim: Dim::Nether,
                    from: None,
                    at: [8.0, 70.0, 8.0],
                    rotation: None,
                    vehicle: None,
                    hurt: None,
                });
            }
            assert_eq!(tick(game), 8192);
            assert!(game.level_has_players(Dim::Nether), "back for a visit");
            for conn in [12, 13] {
                place(game, conn, "minecraft:overworld", 8.0);
            }
            assert_eq!(tick(game), 8192);
        });
    }

    /// Take the two guests out of the server's game as a region does. What is returned holds them.
    fn lend_both_guests(game: &mut crate::game::Game<'_>) -> impl Sized + use<> {
        game.lan.as_ref().unwrap().hub.publish_roster();
        [12, 13].map(|conn| {
            let kit = game.take_player_kit(conn, game.dim).unwrap();
            game.lan.as_mut().unwrap().hub.away.insert(conn);
            kit
        })
    }

    /// Two players stand together in a region and one disconnects there. The other's jump then
    /// leaves nobody behind, so it counts both areas.
    #[test]
    #[ignore = "daily"]
    fn a_player_who_disconnects_in_a_region_leaves_the_ticket_map() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let kits = lend_both_guests(game);
            let mut region = game.streaming.fork();
            region.move_players([(12, Some((0, 0))), (13, Some((0, 0)))].into_iter());
            game.update_dedicated_streaming();
            game.lan.as_ref().unwrap().hub.lan.shared.roster_remove(13);
            region.move_players([(12, Some((0, 0)))].into_iter());
            game.update_dedicated_streaming();
            assert_eq!(region.ticket_slots(), 8192, "nobody moved");
            region.move_players([(12, Some((1000, 0)))].into_iter());
            game.update_dedicated_streaming();
            assert_eq!(region.ticket_slots(), 16_384);
            drop(kits);
        });
    }

    /// Players lent to a region stay in the level, whose ticket map the region's streamer shares.
    #[test]
    #[ignore = "daily"]
    fn regions_share_their_levels_ticket_map() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let place = |game: &mut crate::game::Game<'_>, conn, x: f64| {
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(conn, |guest| guest.position[0] = x)
                    .unwrap();
                game.update_dedicated_streaming();
                game.streaming.ticket_slots()
            };
            assert_eq!(place(game, 13, 8.0), 8192);
            assert_eq!(place(game, 13, 328.0), 8192);
            assert_eq!(place(game, 13, 648.0), 8192);

            let kits = lend_both_guests(game);
            game.update_dedicated_streaming();
            let mut region = game.streaming.fork();
            let here = |x| [(12, Some((0, 0))), (13, Some((x, 0)))].into_iter();
            region.move_players(here(40));
            game.update_dedicated_streaming();
            assert_eq!(region.ticket_slots(), 8192, "nobody moved");
            region.move_players(here(1000));
            game.update_dedicated_streaming();
            assert_eq!(
                game.streaming.ticket_slots(),
                16_384,
                "a jump in the region"
            );
            drop(kits);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn console_and_management_ip_ban_sets_skip_fake_players() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let level = game.level("minecraft:overworld").unwrap();
            game.fake_player(level, 100, "robot").unwrap();
            assert!(game.ip_ban_players("0.0.0.0").is_empty());
            assert_eq!(game.ip_ban_players("127.0.0.1"), [12, 13]);
            // Even with a matching real peer, the fake is not counted as affected.
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(12, |guest| guest.address = "0.0.0.0:1".parse().unwrap())
                .unwrap();
            assert_eq!(game.ip_ban_players("0.0.0.0"), [12]);
            assert_eq!(game.ip_ban_players("127.0.0.1"), [13]);
        });
    }
    #[test]
    fn entities_section_is_off_by_default_and_keeps_the_other_settings_keys() {
        use super::{EntitySettings, parse_entities};
        assert_eq!(parse_entities(""), Ok(EntitySettings::default()));
        assert_eq!(
            parse_entities(
                "[entities]\nvillager_lobotomize = true\nvillager_lobotomize_check_interval = 40\n"
            ),
            Ok(EntitySettings {
                villager_lobotomize: true,
                villager_lobotomize_check_interval: 40,
                ..EntitySettings::default()
            })
        );
        assert_eq!(
            parse_entities(
                "[entities]\ndab = true\nmax_collisions = 8\nvillager_lobotomize = true\n"
            ),
            Ok(EntitySettings {
                villager_lobotomize: true,
                ..EntitySettings::default()
            })
        );
        let tuned = parse_entities(
            "[entities]\ndespawn_range_hard = 80\ndespawn_range_soft = 28\n\
             [entities.spawn_limits]\nmonster = 35\nambient = 0\n",
        )
        .unwrap();
        assert_eq!(tuned.despawn_range_hard, Some(80));
        assert_eq!(tuned.despawn_range_soft, Some(28));
        assert_eq!(tuned.spawn_limits.monster, Some(35));
        assert_eq!(tuned.spawn_limits.ambient, Some(0));
        assert_eq!(tuned.spawn_limits.creature, None);

        for bad in [
            "[entities]\nvillager_lobotomize_check_interval = 0\n",
            "[entities.spawn_limits]\nunknown_category = 5\n",
            "[entities.spawn_limits]\nmonster = 10001\n",
            "[entities]\ndespawn_range_hard = 80\ndespawn_range_soft = 80\n",
            "[entities]\ndespawn_range_hard = 0\n",
        ] {
            assert!(parse_entities(bad).is_err(), "expected error for:\n{bad}");
        }
    }

    #[test]
    fn rolling_restart_accepts_the_loader_property_until_the_supervisor_upgrades() {
        let compatibility = "[properties]\ndisable_vanilla_chunk_loaders = true\n[exploits]\ndisable_rail_duplication = true\n";
        let settings = super::parse_exploits(compatibility).unwrap();
        assert!(settings.disable_vanilla_chunk_loaders && settings.disable_rail_duplication);
        let explicit = format!("{compatibility}disable_vanilla_chunk_loaders = false\n");
        assert!(
            !super::parse_exploits(&explicit)
                .unwrap()
                .disable_vanilla_chunk_loaders
        );
    }

    #[test]
    fn exploits_section_defaults_to_vanilla_and_refuses_unknown_keys() {
        use super::parse_exploits;
        use horizon_server_files::exploits::Exploits;
        assert_eq!(parse_exploits(""), Ok(Exploits::default()));
        assert_eq!(
            parse_exploits("[exploits]\ndisable_rail_duplication = true\n"),
            Ok(Exploits {
                disable_rail_duplication: true,
                disable_carpet_duplication: false,
                disable_gravity_block_duplication: false,
                disable_tnt_duplication: false,
                disable_vanilla_chunk_loaders: false,
            })
        );
        assert_eq!(
            parse_exploits(
                "[exploits]\ndisable_rail_duplication = true\ndisable_carpet_duplication = true\ndisable_gravity_block_duplication = true\ndisable_tnt_duplication = true\ndisable_vanilla_chunk_loaders = true\n"
            ),
            Ok(Exploits {
                disable_rail_duplication: true,
                disable_carpet_duplication: true,
                disable_gravity_block_duplication: true,
                disable_tnt_duplication: true,
                disable_vanilla_chunk_loaders: true,
            })
        );
        for bad in [
            "[exploits]\ndisable_rail_duplication = \"no\"\n",
            "[exploits]\ndisable_unknown_duplication = true\n",
        ] {
            assert!(parse_exploits(bad).is_err(), "expected error for:\n{bad}");
        }
    }

    /// A bypass-prefix player is admitted at login and must not be kicked as
    /// unlisted; a plain unlisted player is still both refused and kickable.
    #[test]
    fn a_bypass_player_is_not_kicked_as_unlisted() {
        let dir = std::env::temp_dir().join(format!("horizon-kick-bypass-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let lists = Lists {
            ops: super::OpList::new(dir.join("ops.json")),
            white: super::WhiteList::new(dir.join("whitelist.json")),
            bans: super::BanList::new(dir.join("banned-players.json")),
            ip_bans: super::IpBanList::new(dir.join("banned-ips.json")),
            use_whitelist: true,
            enforce_whitelist: true,
            op_level: 4,
            player_idle_timeout: 0,
            stop: false,
            autosave: true,
            whitelist_bypass: vec!["00000000-0000-0000-0000-000000000001".into()],
        };
        let bridge = NameAndId {
            id: 1,
            name: "Bridge".into(),
        };
        let plain = NameAndId {
            id: 2,
            name: "Plain".into(),
        };
        assert!(lists.whitelisted(&bridge), "login admits by bypass");
        assert!(
            lists.listed_for_kick(&bridge),
            "the kick spares the same player"
        );
        assert!(!lists.whitelisted(&plain));
        assert!(!lists.listed_for_kick(&plain));
        let _ = fs::remove_dir_all(&dir);
    }

    /// The kick itself (not only its predicate): with enforce-whitelist on, a
    /// bypass guest stays connected while an unlisted guest is kicked.
    #[test]
    #[ignore = "daily"]
    fn enforce_whitelist_kick_spares_bypass_guests() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let dir = std::env::temp_dir()
                .join(format!("horizon-kick-bypass-path-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let lists = super::Lists {
                ops: super::OpList::new(dir.join("ops.json")),
                white: super::WhiteList::new(dir.join("whitelist.json")),
                bans: super::BanList::new(dir.join("banned-players.json")),
                ip_bans: super::IpBanList::new(dir.join("banned-ips.json")),
                use_whitelist: true,
                enforce_whitelist: true,
                op_level: 4,
                player_idle_timeout: 0,
                stop: false,
                autosave: true,
                whitelist_bypass: vec![horizon_protocol::crypto::uuid_string(12)],
            };
            let lists = std::sync::Arc::new(std::sync::Mutex::new(lists));
            game.kick_unlisted_players(&lists);
            let guests = &game.lan.as_ref().unwrap().hub.guests;
            let bypassed = guests.iter().find(|g| g.uuid == 12).unwrap();
            let plain = guests.iter().find(|g| g.uuid == 13).unwrap();
            assert!(!bypassed.disconnect_pending, "the bypass guest is spared");
            assert!(plain.disconnect_pending, "the unlisted guest is kicked");
            let _ = fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn whitelist_bypass_file_takes_uuid_prefixes_and_refuses_junk() {
        let ok =
            parse_whitelist_bypass("# Bedrock\n00000000-0000-0000-0009-  # floodgate\n\n").unwrap();
        assert_eq!(ok, vec!["00000000-0000-0000-0009-".to_owned()]);
        assert!(
            parse_whitelist_bypass("0-").is_err(),
            "a short prefix would match nearly everyone"
        );
        assert!(parse_whitelist_bypass("not-a-uuid-at-all").is_err());
    }

    /// ServerGamePacketListenerImpl.tick: a player idle past `player-idle-timeout` minutes is kicked,
    /// unless the End poem is showing (`ServerPlayer.wonGame`), which sends no action.
    #[test]
    fn a_player_watching_the_end_credits_is_not_kicked_for_idling() {
        use super::idles_out;
        // 5 minutes: 6000 ticks. One more is over the limit.
        assert!(!idles_out(6000, 5, false));
        assert!(idles_out(6001, 5, false));
        assert!(!idles_out(6001, 5, true));
        assert!(!idles_out(1_000_000, 5, true));
        // The credits are over (won_game false again): the same idle time kicks.
        assert!(idles_out(1_000_000, 5, false));
        // 0 or less: no timeout.
        assert!(!idles_out(1_000_000, 0, false));
        assert!(!idles_out(1_000_000, -3, false));
    }

    /// Vanilla's words, with how far behind the server is in milliseconds and in whole ticks.
    #[test]
    fn the_overload_warning_reads_as_vanilla_s() {
        let tick = std::time::Duration::from_millis(50);
        assert_eq!(
            overload_warning(std::time::Duration::from_millis(13_027), tick),
            "Can't keep up! Is the server overloaded? Running 13027ms or 260 ticks behind"
        );
    }

    /// MinecraftServer.tickServer: a tick only counts toward pause-when-empty with no player and
    /// no `/tick sprint` running (`ServerTickRateManager.isSprinting`); a sprint on an empty server
    /// keeps the count at 0, so it is never paused, and the count starts again after it.
    #[test]
    fn a_sprint_on_an_empty_server_does_not_count_toward_the_pause() {
        let pause_after = 60 * 20;
        let mut empty_ticks = 0;
        // One server tick: (players, a `/pregen` task, a `/tick sprint`) -> paused.
        let tick = |empty_ticks: &mut i32, players, pregen, sprinting| {
            super::count_empty_tick(empty_ticks, pause_after, players, pregen, sprinting)
        };
        for _ in 0..2000 {
            assert!(!tick(&mut empty_ticks, 0, false, true));
        }
        assert_eq!(empty_ticks, 0);
        // The sprint ended: 1200 empty ticks later the server pauses, not before.
        for n in 1..=pause_after {
            assert_eq!(
                tick(&mut empty_ticks, 0, false, false),
                n == pause_after,
                "tick {n}"
            );
        }
        // A sprint that starts while paused resumes the server at once.
        assert!(!tick(&mut empty_ticks, 0, false, true));
        assert_eq!(empty_ticks, 0);
        // A player, or a `/pregen` task, resets the count too.
        empty_ticks = 5;
        assert!(!tick(&mut empty_ticks, 1, false, false));
        assert_eq!(empty_ticks, 0);
        empty_ticks = 5;
        assert!(!tick(&mut empty_ticks, 0, true, false));
        assert_eq!(empty_ticks, 0);
        // pause-when-empty-seconds=0 never pauses and leaves the count alone.
        empty_ticks = 5;
        assert!(!super::count_empty_tick(
            &mut empty_ticks,
            0,
            0,
            false,
            false
        ));
        assert_eq!(empty_ticks, 5);
    }

    /// An empty server gives its memory back 5 s after the last player left and again at 30 s,
    /// then no more until someone has been on again (the loop then starts from None).
    #[test]
    fn an_empty_server_gives_memory_back_twice() {
        let left = Instant::now();
        let at = |s: u64| left + Duration::from_secs(s);
        let due = |given_back, s| super::give_back_due(Some(left), given_back, at(s));
        assert!(!due(0, 4));
        assert!(due(0, 5));
        assert!(!due(1, 29));
        assert!(due(1, 30));
        assert!(!due(2, 3600));
        assert!(!super::give_back_due(None, 0, at(3600)));
    }

    /// A `/pregen` task on an empty server: no pass runs under it, however long it takes, and both
    /// run once it is over.
    #[test]
    fn a_pregeneration_puts_off_giving_memory_back() {
        let start = Instant::now();
        let (mut since, mut given_back) = (None, 0);
        let mut due = |busy, s| {
            let now = start + Duration::from_secs(s);
            let due = super::empty_pass_due(&mut since, &mut given_back, busy, now);
            given_back += usize::from(due);
            due
        };
        assert!(!due(false, 0));
        assert!(due(false, 5));
        for s in 6..600 {
            assert!(!due(true, s), "second {s}");
        }
        assert!(!due(false, 600));
        assert!(due(false, 605));
        assert!(due(false, 630));
        assert!(!due(false, 4000));
    }

    /// A `panic!("literal")` carries a `&str`, a formatted one a `String`; anything else is
    /// named as unknown, so the crash line is never empty.
    #[test]
    fn a_panic_payload_is_read_as_text() {
        let literal = std::panic::catch_unwind(|| panic!("a literal")).unwrap_err();
        assert_eq!(panic_message(literal.as_ref()), "a literal");
        let n = 3;
        let formatted = std::panic::catch_unwind(|| panic!("tick {n}")).unwrap_err();
        assert_eq!(panic_message(formatted.as_ref()), "tick 3");
        let other = std::panic::catch_unwind(|| std::panic::panic_any(7_u8)).unwrap_err();
        assert_eq!(panic_message(other.as_ref()), "unknown panic");
    }

    const LOGIN: &str = "Player[/127.0.0.1:0] logged in with entity id 2 at (0.5, 115.0, 0.5)";
    const WARNING: &str = "Authentication warning";
    const READY: &str = "horizon-console-log-ready\n";
    const CHILD_HOME: &str = "HORIZON_TEST_CONSOLE_LOG_HOME";

    fn assert_log_lines(text: &str) {
        let expected = [
            format!("] [Server thread/INFO]: {LOGIN}"),
            format!("] [User Authenticator #1/WARN]: {WARNING}"),
        ];
        assert_eq!(text.lines().count(), expected.len());
        for (line, suffix) in text.lines().zip(expected) {
            assert!(line.starts_with('['));
            assert!(chrono::NaiveTime::parse_from_str(&line[1..9], "%H:%M:%S").is_ok());
            assert_eq!(&line[9..], suffix);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn console_logging_survives_closed_stdout() {
        if let Some(home) = std::env::var_os(CHILD_HOME) {
            horizon_client::logging::init(std::path::Path::new(&home), "Server thread");
            // Let the parent close the real stdout pipe only after libtest's startup output.
            io::stdout().write_all(READY.as_bytes()).unwrap();
            io::stdout().flush().unwrap();
            io::stdin().read_exact(&mut [0]).unwrap();
            std::thread::Builder::new()
                .name("Server thread".into())
                .spawn(|| {
                    let captured = capture_log(|| {
                        log("INFO", LOGIN);
                        log_from("User Authenticator #1", "WARN", WARNING);
                    });
                    assert_eq!(captured, [LOGIN, WARNING]);
                    horizon_client::logging::flush();
                })
                .unwrap()
                .join()
                .unwrap();
            // Libtest's final status also writes to stdout; only the game logger is under test.
            std::process::exit(0);
        }

        for closed_stdout in [false, true] {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let home = std::env::temp_dir().join(format!(
                "horizon-console-log-test-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir(&home).unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "game::dedicated::tests::console_logging_survives_closed_stdout",
                    "--nocapture",
                ])
                .env(CHILD_HOME, &home)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let mut stdout = BufReader::new(child.stdout.take().unwrap());
            loop {
                let mut line = String::new();
                assert!(
                    stdout.read_line(&mut line).unwrap() > 0,
                    "child was not ready"
                );
                if line.ends_with(READY) {
                    break;
                }
            }
            if closed_stdout {
                drop(stdout); // No reader remains: the next console write gets EPIPE.
            } else {
                child.stdout = Some(stdout.into_inner());
            }
            child.stdin.take().unwrap().write_all(&[1]).unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "closed_stdout={closed_stdout}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            if !closed_stdout {
                assert_log_lines(std::str::from_utf8(&output.stdout).unwrap());
            }
            assert_log_lines(&fs::read_to_string(home.join("logs/latest.log")).unwrap());
            fs::remove_dir_all(home).unwrap();
        }
    }

    /// One stop signal ends a dedicated server's search for its world spawn, though the terrain
    /// never comes (this fixture streams none), and leaves no spawn. In a process of its own: the
    /// signals are counted for the whole process, and a second one ends it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    #[ignore = "daily"]
    fn a_stop_signal_ends_the_search_for_the_world_spawn() {
        const CHILD: &str = "HORIZON_TEST_SPAWN_STOP_CHILD";
        const RETURNED: &str = "the search ended";
        if std::env::var_os(CHILD).is_some() {
            crate::game::native_entity_refs::tests::with_game(|game| {
                game.options.execution_role =
                    crate::game::execution_role::ExecutionRole::DedicatedServer;
                game.level.spawn = None;
                game.level.world_spawn = None;
                horizon_threads::catch_stop_signals();
                let asked = std::thread::spawn(|| {
                    std::thread::sleep(Duration::from_millis(300));
                    let sent = Command::new("kill")
                        .args(["-TERM", &std::process::id().to_string()])
                        .status()
                        .unwrap();
                    assert!(sent.success());
                });
                game.settle_spawn().unwrap();
                assert_eq!(horizon_threads::stop_requests(), 1, "it ended on its own");
                asked.join().unwrap();
                assert_eq!((game.level.spawn, game.level.world_spawn), (None, None));
                println!("{RETURNED}");
            });
            return;
        }
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--include-ignored",
                "--exact",
                "game::dedicated::tests::a_stop_signal_ends_the_search_for_the_world_spawn",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        while child.try_wait().unwrap().is_none() {
            if std::time::Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("the signal did not end the search");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let output = child.wait_with_output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains(RETURNED),
            "{text}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// `BanPlayerCommands.banPlayers` skips a player who `isBanned`, and `BanIpCommands.banIp` refuses an
    /// address that is: the console's `/ban` and `/ban-ip` of one banned already change nothing (the first
    /// reason stays, and the console hears "Nothing changed"), whatever reason they give.
    #[test]
    fn the_console_does_not_ban_again_who_is_banned_already() {
        let dir = std::env::temp_dir().join(format!("horizon-console-ban-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut lists = Lists {
            ops: super::OpList::new(dir.join("ops.json")),
            white: super::WhiteList::new(dir.join("whitelist.json")),
            bans: BanList::new(dir.join("banned-players.json")),
            ip_bans: super::IpBanList::new(dir.join("banned-ips.json")),
            use_whitelist: false,
            enforce_whitelist: false,
            op_level: 4,
            player_idle_timeout: 0,
            stop: false,
            autosave: true,
            whitelist_bypass: Vec::new(),
        };
        let alpha = NameAndId {
            id: 0x5ca1ab1e,
            name: "Alpha".into(),
        };
        assert!(lists.ban(&alpha, "Server", Some("cheating".into())));
        assert!(!lists.ban(&alpha, "Server", Some("again".into())));
        assert!(!lists.ban(&alpha, "Server", None));
        let reason = lists.bans.get(&alpha).and_then(|b| b.reason.clone());
        assert_eq!(reason.as_deref(), Some("cheating"));
        assert!(lists.ban_ip("1.2.3.4", Some("spam".into())));
        assert!(!lists.ban_ip("1.2.3.4", Some("more spam".into())));
        let reason = lists
            .ip_bans
            .get(&"1.2.3.4".to_owned())
            .and_then(|b| b.reason.clone());
        assert_eq!(reason.as_deref(), Some("spam"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// The warning follows the legacy file, not the mods installed: an installed `punishments`
    /// that hasn't imported it yet (the mod moves the file once it has) still leaves players
    /// unmuted, and a file with no active mute left needs nothing.
    #[test]
    fn old_mutes_are_reported_while_the_file_holds_active_ones_whatever_is_installed() {
        let dir = std::env::temp_dir().join(format!("horizon-mutes-left-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mutes = dir.join("chat-filter-mutes.json");
        let bans = BanList::new(dir.join("banned-players.json"));
        let now = horizon_server_files::duration::now_millis();
        let punishments = |id: &str| id == "punishments";
        let nothing = |_: &str| false;
        fs::write(
            &mutes,
            r#"{"mutes":[{"uuid":"00000000-0000-0000-0000-000000000007","name":"Ann","until":null},
                         {"uuid":"00000000-0000-0000-0000-000000000008","name":"Bo","until":1}]}"#,
        )
        .unwrap();
        for installed in [&punishments as &dyn Fn(&str) -> bool, &nothing] {
            let warning =
                removed_moderation_warning(&mutes, &bans, now, installed).expect("warned");
            assert!(warning.contains("chat-filter-mutes.json"), "{warning}");
        }
        fs::write(
            &mutes,
            r#"{"mutes":[{"uuid":"00000000-0000-0000-0000-000000000008","name":"Bo","until":1}]}"#,
        )
        .unwrap();
        assert_eq!(
            removed_moderation_warning(&mutes, &bans, now, nothing),
            None
        );
        // No file (moved away by the mod, or never written): nothing to say.
        assert_eq!(
            removed_moderation_warning(&dir.join("absent.json"), &bans, now, nothing),
            None
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// An old mutes file the server can't read is reported, with the error: only a missing file
    /// means there are no old mutes.
    #[test]
    fn an_old_mutes_file_that_cant_be_read_is_reported() {
        let dir = std::env::temp_dir().join(format!("horizon-mutes-unread-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        // A folder where the file should be: reading it fails, and not with `NotFound`.
        let mutes = dir.join("chat-filter-mutes.json");
        fs::create_dir_all(&mutes).unwrap();
        let bans = BanList::new(dir.join("banned-players.json"));
        let now = horizon_server_files::duration::now_millis();
        let warning = removed_moderation_warning(&mutes, &bans, now, |_: &str| false)
            .expect("an unreadable file warns");
        assert!(warning.contains("can't read ("), "{warning}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn old_mutes_and_temporary_bans_are_reported_until_punishments_is_installed() {
        let dir = std::env::temp_dir().join(format!("horizon-moved-bans-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mutes = dir.join("chat-filter-mutes.json");
        let mut bans = BanList::new(dir.join("banned-players.json"));
        let now = 1_800_000_000_000;
        let mut ban = |id: u128, by: &str, expires: Option<i64>| {
            let user = NameAndId {
                id,
                name: format!("p{id}"),
            };
            bans.add(BanEntry::new(user, Some(by.into()), expires, None));
        };
        // Neither a permanent ban nor an ended one is old data.
        ban(1, "Alex", None);
        ban(2, "Alex", Some(now - 1));
        let installed = |id: &str| id == "chat_guard";
        assert_eq!(
            removed_moderation_warning(&mutes, &bans, now, installed),
            None
        );

        fs::write(&mutes, r#"{"mutes":[{"uuid":"00000000-0000-0000-0000-000000000007","name":"Ann","until":null}]}"#).unwrap();
        let warning = removed_moderation_warning(&mutes, &bans, now, installed).unwrap();
        assert!(warning.contains("punishments"), "{warning}");
        assert!(warning.contains("chat-filter-mutes.json"), "{warning}");
        assert!(warning.contains(". Left in place for it: "), "{warning}");
        assert!(!warning.contains("temporary ban"), "{warning}");

        bans.add(BanEntry::new(
            NameAndId {
                id: 4,
                name: "p4".into(),
            },
            Some("Server".into()),
            Some(now + 60_000),
            None,
        ));
        let warning = removed_moderation_warning(&mutes, &bans, now, installed).unwrap();
        assert!(warning.contains("1 temporary ban(s)"), "{warning}");
        // With the mod the bans are its own to read; the mutes it hasn't imported are still told.
        let installed = |id: &str| id == "punishments";
        let warning = removed_moderation_warning(&mutes, &bans, now, installed).unwrap();
        assert!(!warning.contains("temporary ban"), "{warning}");
        // The data stays for the mod to import.
        assert!(mutes.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    /// Every temporary ban still running is told, whoever its free-form source names: a ban naming
    /// an installed mod may be the old `/tempban`'s all the same.
    #[test]
    fn every_running_temporary_ban_is_told_whatever_its_source_names() {
        let dir = std::env::temp_dir().join(format!("horizon-any-source-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut bans = BanList::new(dir.join("banned-players.json"));
        let now = 1_800_000_000_000;
        bans.add(BanEntry::new(
            NameAndId {
                id: 5,
                name: "p5".into(),
            },
            Some("chat_guard".into()),
            Some(now + 60_000),
            None,
        ));
        let installed = |id: &str| id == "chat_guard";
        let warning =
            removed_moderation_warning(&dir.join("chat-filter-mutes.json"), &bans, now, installed)
                .expect("warned");
        assert!(warning.contains("1 temporary ban(s)"), "{warning}");
        // Such a ban may be another mod's: the advice is for the old `/tempban`'s.
        assert!(
            warning.contains("if these came from the old /tempban, install the punishments"),
            "{warning}"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// A temporary ban the old `/tempban` wrote (a vanilla entry with `expires`) holds after a
    /// restart, read back from `banned-players.json` with no mod, and one whose end has passed
    /// doesn't.
    #[test]
    fn a_legacy_temporary_ban_holds_after_a_restart_and_then_ends() {
        use horizon_server_files::user_lists::format_date;
        let dir =
            std::env::temp_dir().join(format!("horizon-legacy-tempban-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // The file keeps whole seconds; an hour either side of now leaves the clock no say.
        let now = now_millis() / 1000 * 1000;
        let entry = |id: u8, name: &str, end: i64| {
            format!(
                r#"{{"uuid":"00000000-0000-0000-0000-00000000000{id}","name":"{name}","created":"{}","source":"Op","expires":"{}","reason":"griefing"}}"#,
                format_date(now - 7_200_000),
                format_date(end)
            )
        };
        fs::write(
            dir.join("banned-players.json"),
            format!(
                "[{},{}]",
                entry(1, "Steve", now + 3_600_000),
                entry(2, "Alex", now - 3_600_000)
            ),
        )
        .unwrap();
        // The restart: a fresh list loads the file.
        let mut lists = Lists {
            ops: super::OpList::new(dir.join("ops.json")),
            white: super::WhiteList::new(dir.join("whitelist.json")),
            bans: BanList::new(dir.join("banned-players.json")),
            ip_bans: super::IpBanList::new(dir.join("banned-ips.json")),
            use_whitelist: false,
            enforce_whitelist: false,
            op_level: 4,
            player_idle_timeout: 0,
            stop: false,
            autosave: true,
            whitelist_bypass: Vec::new(),
        };
        lists.bans.load().unwrap();
        let address: std::net::SocketAddr = "127.0.0.1:25565".parse().unwrap();
        let steve = NameAndId {
            id: 1,
            name: "Steve".into(),
        };
        assert!(
            lists.can_login(address, &steve).is_some(),
            "held after the restart"
        );
        let alex = NameAndId {
            id: 2,
            name: "Alex".into(),
        };
        assert!(lists.can_login(address, &alex).is_none(), "ended on time");
        fs::remove_dir_all(dir).unwrap();
    }

    /// A temporary ban (a mod's `player_ban_until`) keeps the player out and says when it ends;
    /// once it has ended, or after `/pardon`, they come in.
    #[test]
    fn a_temporarily_banned_player_is_refused_with_the_end_until_it_has_passed() {
        let dir = std::env::temp_dir().join(format!("horizon-can-login-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut lists = Lists {
            ops: super::OpList::new(dir.join("ops.json")),
            white: super::WhiteList::new(dir.join("whitelist.json")),
            bans: BanList::new(dir.join("banned-players.json")),
            ip_bans: super::IpBanList::new(dir.join("banned-ips.json")),
            use_whitelist: false,
            enforce_whitelist: false,
            op_level: 4,
            player_idle_timeout: 0,
            stop: false,
            autosave: true,
            whitelist_bypass: Vec::new(),
        };
        // Every translation key and string in a message, in the order they come.
        fn words(tag: &super::Tag, out: &mut Vec<String>) {
            match tag {
                super::Tag::String(s) => out.push(s.to_string_lossy()),
                super::Tag::List(items) => items.iter().for_each(|t| words(t, out)),
                super::Tag::Compound(_) => {
                    for key in ["translate", "with", "extra"] {
                        if let Some(t) = tag.get(key) {
                            words(t, out);
                        }
                    }
                }
                _ => {}
            }
        }
        let message = |tag: Option<super::Tag>| {
            let mut out = Vec::new();
            words(&tag.expect("a refusal"), &mut out);
            out.join(" | ")
        };
        let address: std::net::SocketAddr = "127.0.0.1:25565".parse().unwrap();
        let user = |id: u128, name: &str| NameAndId {
            id,
            name: name.into(),
        };
        let ban = |user: &NameAndId, expires: Option<i64>| {
            BanEntry::new(
                user.clone(),
                Some("Op".into()),
                expires,
                Some("griefing".into()),
            )
        };
        let (steve, alex, dee) = (user(1, "Steve"), user(2, "Alex"), user(3, "Dee"));
        // Free until banned.
        assert!(lists.can_login(address, &steve).is_none());
        // A ban for an hour: refused, with the reason and when it ends.
        lists.bans.add(ban(&steve, Some(now_millis() + 3_600_000)));
        let refused = message(lists.can_login(address, &steve));
        assert!(
            refused.contains("multiplayer.disconnect.banned.reason"),
            "{refused}"
        );
        assert!(
            refused.contains("multiplayer.disconnect.banned.expiration"),
            "{refused}"
        );
        assert!(refused.contains("griefing"), "{refused}");
        // A permanent ban is refused with no end.
        lists.bans.add(ban(&alex, None));
        let refused = message(lists.can_login(address, &alex));
        assert!(!refused.contains("expiration"), "{refused}");
        // A ban that has ended lets the player in, and the list drops it.
        lists.bans.add(ban(&dee, Some(now_millis() - 1_000)));
        assert!(lists.can_login(address, &dee).is_none());
        assert!(!lists.bans.contains(&dee));
        // `/pardon` lifts the hour's ban.
        assert!(lists.bans.remove(&steve));
        assert!(lists.can_login(address, &steve).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    /// The login check asks every spelling of the address: an ended entry in one doesn't hide a
    /// ban for good in another.
    #[test]
    fn an_ended_spelling_of_an_address_still_refuses_its_login() {
        for (ended, forever) in [
            ("::ffff:203.0.113.7", "203.0.113.7"),
            ("0:0:0:0:0:0:0:1", "::1"),
        ] {
            let dir =
                std::env::temp_dir().join(format!("horizon-ip-spellings-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let mut lists = Lists {
                ops: super::OpList::new(dir.join("ops.json")),
                white: super::WhiteList::new(dir.join("whitelist.json")),
                bans: BanList::new(dir.join("banned-players.json")),
                ip_bans: super::IpBanList::new(dir.join("banned-ips.json")),
                use_whitelist: false,
                enforce_whitelist: false,
                op_level: 4,
                player_idle_timeout: 0,
                stop: false,
                autosave: true,
                whitelist_bypass: Vec::new(),
            };
            let ip_ban = |address: &str, expires: Option<i64>| {
                BanEntry::new(address.to_owned(), None, expires, None)
            };
            lists
                .ip_bans
                .add(ip_ban(ended, Some(now_millis() - 60_000)));
            lists.ip_bans.add(ip_ban(forever, None));
            let eve = NameAndId {
                id: 5,
                name: "Eve".into(),
            };
            let address = std::net::SocketAddr::new(ended.parse().unwrap(), 25565);
            assert!(
                lists.can_login(address, &eve).is_some(),
                "{ended} / {forever}"
            );
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[cfg(test)]
#[path = "console_profile_tests.rs"]
mod console_profile_tests;

#[cfg(test)]
mod console_source_tests {
    use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
    use horizon_client::chunk::Chunk;
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;

    /// Runs `command` as the console does and returns whether it worked and every message it printed.
    fn console(game: &mut Game<'_>, command: &str) -> (bool, String) {
        game.chat_capture = Some(Vec::new());
        let ok = game.as_console_in_overworld(|g| g.run_command(command));
        let said = game.chat_capture.take().unwrap_or_default();
        let said = said
            .iter()
            .map(|t| t.component().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        (ok, said)
    }

    /// `MinecraftServer.createCommandSourceStack`: the console's source has no entity and is named "Server"
    /// (an RCON client's, `RconConsoleSource`, "Rcon"): `/me` says so, and `teammsg`, which needs an entity,
    /// refuses it (`permissions.requires.entity`) instead of running as the player in place.
    #[test]
    #[ignore = "daily"]
    fn the_console_runs_as_the_server_not_the_player_in_place() {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
        );
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        let (ok, said) = console(&mut game, "me waves");
        assert!(
            ok && said.contains("chat.type.emote") && said.contains("\"Server\""),
            "{said}"
        );
        game.rcon_source = true;
        let (ok, said) = console(&mut game, "me waves");
        assert!(ok && said.contains("\"Rcon\""), "{said}");
        game.rcon_source = false;
        let (ok, said) = console(&mut game, "teammsg hi");
        assert!(
            !ok && said.contains("permissions.requires.entity"),
            "{said}"
        );
        // The console's source is put back after each line.
        assert!(game.command_source.is_none());
    }

    /// `say` at the console: the message goes through `MessageArgument`, as a player's does. A selector
    /// becomes the names it selects (none for the console's own `@s`), and a bad one fails the command
    /// instead of reaching the players as the text that was typed.
    #[test]
    #[ignore = "daily"]
    fn the_consoles_say_resolves_and_checks_its_selectors() {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("prepared resources required"),
        );
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut resources = None;
        let res = resources.insert(loaded.resources);
        let mut game = Game::new(
            res,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert_eq!(
            game.console_say_message("say hello"),
            Ok("hello".to_owned())
        );
        assert_eq!(
            game.console_say_message("say hello @s")
                .map(|m| m.trim_end().to_owned()),
            Ok("hello".to_owned())
        );
        let (ok, _) = console(&mut game, "summon pig 0 80 0 {NoAI:1b}");
        assert!(ok);
        assert_eq!(
            game.console_say_message("say hi @e[type=pig]"),
            Ok("hi Pig".to_owned())
        );
        let failed = game
            .console_say_message("say @e[type=nothing]")
            .expect_err("an unknown entity type fails the command");
        assert_eq!(
            failed.first().map(|t| t.plain()).as_deref(),
            Some("Invalid or unknown entity type 'minecraft:nothing'")
        );
    }
}

#[cfg(test)]
mod console_command_hook_tests {
    use crate::game::native_entity_refs::tests::with_game;
    use mod_api::{ConsoleCommandEvent, Flow, Hooks, ModEntry, ServerHost};
    use std::sync::{Arc, Mutex};

    /// Hears every console line and cancels the ones that start with `secret`.
    struct Probe(Arc<Mutex<Vec<(String, String)>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Probe {
        fn console_command(
            &self,
            _: &mut dyn ServerHost,
            event: &mut ConsoleCommandEvent<'_>,
        ) -> Flow {
            self.0
                .lock()
                .unwrap()
                .push((event.line.to_string(), event.source.to_string()));
            if event.line.starts_with("secret") {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }

    /// The console line without its slash is heard with its source, and a cancel stops it.
    #[test]
    #[ignore = "daily"]
    fn a_mod_hears_and_cancels_a_console_line() {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "console-probe",
            Box::new(Probe(Arc::clone(&heard))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                assert!(game.console_line_allowed("list"));
                game.rcon_source = true;
                assert!(!game.console_line_allowed("secret setkey 1"));
                game.rcon_source = false;
                assert_eq!(
                    *heard.lock().unwrap(),
                    [
                        ("list".to_owned(), "console".to_owned()),
                        ("secret setkey 1".to_owned(), "rcon".to_owned()),
                    ]
                );
            });
        });
    }
}

#[cfg(test)]
mod force_upgrade_tests {
    use super::{ForceUpgrade, capture_log, force_upgrade_existing_world};
    use horizon_core::nbt::{Limits, NamedTag, Tag};
    use horizon_core::position::ChunkPos;
    use horizon_world::compression::Compression;
    use horizon_world::region::{ChunkRecord, RegionFile};

    /// `Main.main` with `--forceUpgrade`: every chunk of an existing world is brought to the current
    /// DataVersion before the server starts, with `Main.forceUpgrade`'s log lines.
    #[test]
    fn force_upgrade_rewrites_old_chunks_before_the_server_starts() {
        let dir =
            std::env::temp_dir().join(format!("horizon-force-upgrade-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        horizon_client::save::write_dat(
            &dir.join("level.dat"),
            Tag::compound([(
                "Data",
                Tag::compound([
                    ("version", Tag::Int(19133)),
                    ("DataVersion", Tag::Int(horizon_world::WORLD_DATA_VERSION)),
                ]),
            )]),
        )
        .unwrap();
        let file = dir.join("dimensions/minecraft/overworld/entities/r.0.0.mca");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let chunk = NamedTag {
            name: "".into(),
            tag: Tag::compound([
                ("DataVersion", Tag::Int(4000)),
                ("Position", Tag::IntArray(vec![0, 0])),
                ("Entities", Tag::List(vec![])),
            ]),
        };
        let record =
            ChunkRecord::from_nbt(&chunk, Compression::Zlib, 1, Limits::default()).unwrap();
        RegionFile::open_writable(&file, true)
            .unwrap()
            .write(ChunkPos::new(0, 0), &record)
            .unwrap();

        let upgrade = ForceUpgrade::requested(true, false, false).unwrap();
        let lock = horizon_client::save::SessionLock::acquire(&dir).unwrap();
        let lines = capture_log(|| force_upgrade_existing_world(&dir, upgrade, &lock).unwrap());

        let saved = RegionFile::open(&file)
            .unwrap()
            .read(ChunkPos::new(0, 0))
            .unwrap()
            .unwrap()
            .nbt(Limits::default())
            .unwrap()
            .tag;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            saved.get("DataVersion"),
            Some(&Tag::Int(horizon_world::WORLD_DATA_VERSION))
        );
        assert_eq!(
            lines.first().map(String::as_str),
            Some("Forcing world upgrade!")
        );
    }

    #[test]
    fn force_upgrade_refuses_native_world() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-force-upgrade-native-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        horizon_client::save::Level::default()
            .write_new_native(&dir)
            .unwrap();
        let upgrade = ForceUpgrade::requested(true, false, false).unwrap();
        let lock = horizon_client::save::SessionLock::acquire(&dir).unwrap();
        let error = force_upgrade_existing_world(&dir, upgrade, &lock)
            .expect_err("native world should refuse --forceUpgrade");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            error.to_string().contains("native Horizon chunk storage"),
            "{error}"
        );
    }

    #[test]
    fn feature_seed_salt_property_parses_decimal_hex_and_rejects_garbage() {
        use super::parse_feature_seed_salt;
        assert_eq!(parse_feature_seed_salt(None), Ok(0));
        assert_eq!(parse_feature_seed_salt(Some("   ")), Ok(0));
        assert_eq!(parse_feature_seed_salt(Some("-42")), Ok(-42));
        assert_eq!(
            parse_feature_seed_salt(Some("0x5A17BEEF12345678")),
            Ok(0x5A17_BEEF_1234_5678_u64 as i64)
        );
        assert_eq!(
            parse_feature_seed_salt(Some("18446744073709551615")),
            Ok(-1)
        );
        assert!(parse_feature_seed_salt(Some("not-a-salt")).is_err());
    }
}
