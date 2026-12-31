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
mod listener;
mod management;
pub(super) mod report;
mod startup;
mod status;
mod tick_loop;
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
        let mut setup = SETUP
            .get()
            .and_then(|m| m.lock().unwrap().take())
            .ok_or("dedicated server not prepared")?;
        let Some(mut state) = self.start_dedicated(&mut setup, startup_began)? else {
            return Ok(());
        };
        self.run_dedicated_ticks(
            &mut state,
            setup.props.function_permission_level.clamp(0, 4) as u8,
            setup.props.max_tick_time,
        )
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

include!("watchdog.rs");
include!("config.rs");
include!("lists.rs");
include!("presets.rs");
include!("streaming.rs");
include!("console.rs");

#[cfg(test)]
mod console_command_hook_tests;
#[cfg(test)]
#[path = "console_profile_tests.rs"]
mod console_profile_tests;
#[cfg(test)]
mod console_source_tests;
#[cfg(test)]
mod force_upgrade_tests;
#[cfg(test)]
mod new_world_preset_tests;
#[cfg(test)]
mod preset_dimensions_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod watchdog_stats_tests;
