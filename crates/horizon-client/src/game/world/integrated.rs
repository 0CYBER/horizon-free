//! The integrated server (`IntegratedServer`): single player's world runs on
//! its own "Server thread", as vanilla's does, and the window joins it as a
//! player through memory, so a world tick never holds up a frame.
//!
//! The window asks its server for what only the server knows (Open to LAN,
//! the world's options) with [`Integrated::call`], as vanilla's client calls
//! into its `IntegratedServer`.
//!
//! Every single-player world runs this way; LAN guests and dedicated servers
//! use the same server code.
use super::{
    Dim, Game, Options, PackResources, Resources, UiResources, WorldIcon,
    execution_role::ExecutionRole,
    lan::{
        LanSettings, Owner,
        sync::{SyncPreload, preload_sync_data},
    },
    world_loading::{OpenFailure, WorldLoader, WorldRequest},
};
use horizon_client::level_loading::{STATUS_RADIUS, Stage};
use horizon_client::spans::startup;
use horizon_client::{
    Result,
    audio::Audio,
    lan::{Lan, MAX_PLAYERS, NetConfig, OwnerProfile, hub::HubConfig},
    settings::Settings,
    title::WorldOptions,
};
use horizon_protocol::connection::Pipe;
use horizon_protocol::{crypto::offline_uuid, text::translatable};
use std::{
    net::TcpListener,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicI32, AtomicU16, AtomicU32, AtomicU64, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel, sync_channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

#[path = "integrated/capture.rs"]
pub(super) mod capture;

#[path = "integrated/export_clock.rs"]
mod export_clock;
pub(super) use export_clock::ExportLockstep;

/// How long the window waits for the server thread to answer a `call`.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// The error of a `call` without an answer: the server stopped, or it was
/// busy past `CALL_TIMEOUT` (the log says which).
pub(super) const NO_ANSWER: &str =
    "the integrated server stopped or did not answer within 10 s (the game log says which)";

/// The server thread holds its `Game` by value and runs every tick on it.
/// It reserves the same guest limit and host headroom as the main thread.
const SERVER_THREAD_STACK: usize =
    horizon_guest_stack::GUEST_STACK_BYTES + horizon_guest_stack::HOST_HEADROOM;

/// `horizon_threads::server_core::take`, told in the log: the server thread keeps one physical
/// core while cooperating workers avoid it, until the hold drops as the thread ends.
pub(super) fn take_server_core() -> Option<horizon_threads::server_core::ServerCore> {
    let core = horizon_threads::server_core::take()?;
    log::info!(
        "Horizon: the server thread is pinned to CPUs {:?}",
        core.cpus()
    );
    Some(core)
}

/// The server thread's stack size: [`SERVER_THREAD_STACK`], or what `RUST_MIN_STACK` asks for
/// when that is larger. std reads the variable only for a thread spawned without a size, and
/// harnesses raise it for this thread (`tools/test_wind_burst_hook.py`, the parity tools).
pub(in crate::game) fn server_thread_stack() -> usize {
    static SIZE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *SIZE.get_or_init(|| stack_for(std::env::var("RUST_MIN_STACK").ok().as_deref()))
}

/// [`SERVER_THREAD_STACK`], or `min_stack` (a byte count, as std parses `RUST_MIN_STACK`) when
/// that is larger.
fn stack_for(min_stack: Option<&str>) -> usize {
    min_stack
        .and_then(|bytes| bytes.parse::<usize>().ok())
        .map_or(SERVER_THREAD_STACK, |bytes| bytes.max(SERVER_THREAD_STACK))
}

/// `LevelLoadProgressTracker.EXPECTED_PLAYER_CHUNKS`: the 7x7 chunks around the spawn.
const PLAYER_CHUNKS: usize = 49;

/// What the window tells its server thread.
#[derive(Default)]
pub(in crate::game) struct Flags {
    #[cfg(test)]
    fail_tick: AtomicBool,
    /// `Minecraft.pause`: a single-player pause screen is open.
    paused: AtomicBool,
    /// The manual clock exposed as a native internal. Game exports own `export_ticks`.
    export_clock: AtomicBool,
    export_ticks: export_clock::Slot,
    stop: AtomicBool,
    finished: AtomicBool,
    failure: Mutex<Option<String>>,
    /// `IntegratedServer.getPort`: the port it is open to the LAN on, 0
    /// while it is not.
    published: AtomicU16,
    smoothed_tick_ms: AtomicU32,
    /// `options.renderDistance` and `options.simulationDistance`, which the
    /// server follows while it runs (IntegratedServer.tickServer).
    render_distance: AtomicI32,
    simulation_distance: AtomicI32,
    /// `options.entityDistanceScaling` (an `f32`'s bits), which
    /// `IntegratedServer.getScaledTrackingDistance` reads on every call.
    entity_distance: AtomicU32,
    /// `MinecraftServer.isCurrentlySaving`: the server is autosaving.
    saving: AtomicBool,
    /// Splitscreen players joined through memory (offline uuids): let in although the world is
    /// not open to the LAN, and the game no longer pauses while they play.
    split_players: Mutex<Vec<u128>>,
    /// The generators of the levels the server has run, by dimension: what
    /// F3's chunk generation entry asks `ServerChunkCache.getGenerator`.
    terrain: Mutex<
        std::collections::HashMap<&'static str, Arc<horizon_client::vanillagen::VanillaTerrain>>,
    >,
    /// What the server's `LevelLoadListener` reports, for the window's
    /// `LevelLoadingScreen` (`LevelLoadTracker.serverProgress/statusView`).
    load: Arc<horizon_client::level_loading::ServerLoadView>,
    /// What the world's upgrade has done (`UpgradeProgress`): the window shows it on
    /// `FileFixerProgressScreen` while the file fixers run, and its Cancel stops them.
    upgrade: Arc<horizon_world::datafix::progress::UpgradeProgress>,
    /// Where the window's debug entries want the server's lines for (its
    /// dimension and feet), and the lines of the last tick there.
    debug_at: Mutex<Option<(Dim, [i32; 3], bool)>>,
    debug: Mutex<super::debug_lines::ServerDebug>,
    /// The world's station tables, its packs' stonecutter and smithing recipes
    /// included: the window lists its station menus by them, as the server
    /// takes the owner's buttons by them (`stonecutter_table`).
    stations: Mutex<Option<Arc<horizon_client::stations::StationData>>>,
    /// Epoch bumped by the server thread when the window must drop its far-terrain
    /// `Lod` and pending `LodRequest` (e.g. before removing vanilla native stores during
    /// `reset_vanilla`), plus the acknowledgement state the window signals once cleared.
    lod_evict_epoch: AtomicU64,
    lod_evict_ack: Mutex<u64>,
    lod_evict_done: Condvar,
}

impl Flags {
    /// Whether splitscreen players are joined: a terrain swap would reach one window only.
    pub(in crate::game) fn has_split_players(&self) -> bool {
        self.split_players
            .lock()
            .map(|players| !players.is_empty())
            .unwrap_or(false)
    }

    /// Asks for the debug entries' server lines at `at`, clearing an old response when the
    /// request changes (so a response for another place cannot be shown meanwhile).
    fn request_debug(&self, at: Option<(Dim, [i32; 3])>, load_map: bool) {
        if let Ok(mut want) = self.debug_at.lock() {
            let next = at.map(|(dim, feet)| (dim, feet, load_map));
            if *want != next {
                *want = next;
                if let Ok(mut debug) = self.debug.lock() {
                    *debug = Default::default();
                }
            }
        }
    }

    /// The debug entries' server lines, only when they answer the current request.
    fn debug_flags(&self) -> super::debug_lines::ServerDebug {
        let wanted = self
            .debug_at
            .lock()
            .ok()
            .and_then(|want| want.map(|(dim, feet, _)| (dim, feet)));
        let lines = self
            .debug
            .lock()
            .map(|debug| debug.clone())
            .unwrap_or_default();
        if lines.at == wanted {
            lines
        } else {
            Default::default()
        }
    }

    fn run_tick(&self, tick: impl FnOnce() -> Result<()>) -> std::result::Result<(), String> {
        let message = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(tick)) {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => error.to_string(),
            Err(panic) => format!(
                "the server thread panicked: {}",
                super::dedicated::panic_message(panic.as_ref())
            ),
        };
        *self.failure.lock().unwrap() = Some(message.clone());
        self.request_stop();
        Err(message)
    }

    fn emergency_save(&self, server: std::thread::ThreadId, timeout: Duration) -> bool {
        if std::thread::current().id() == server || self.finished.load(Ordering::Acquire) {
            return true;
        }
        log::warn!("Horizon: saving the world before the crash");
        self.request_stop();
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

    /// Ask the window thread to drop its far-terrain `Lod` and pending `LodRequest`,
    /// waiting up to `timeout` (or until `stop` is requested) for it to acknowledge.
    pub(super) fn evict_client_lod(&self, timeout: Duration) -> bool {
        let target = self.lod_evict_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        let deadline = Instant::now() + timeout;
        let mut ack = self
            .lod_evict_ack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *ack < target && !self.stop.load(Ordering::Acquire) {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (guard, result) = self
                .lod_evict_done
                .wait_timeout(ack, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ack = guard;
            if result.timed_out() && *ack < target {
                return false;
            }
        }
        *ack >= target
    }

    /// Run `clear` on the window thread if the server thread bumped `lod_evict_epoch`
    /// since the last acknowledgement, then wake the waiting server thread.
    #[cfg(test)]
    pub(super) fn service_lod_eviction(&self, clear: impl FnOnce()) {
        let target = self.lod_evict_epoch.load(Ordering::Acquire);
        if target == 0 {
            return;
        }
        let already = *self
            .lod_evict_ack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if already >= target {
            return;
        }
        clear();
        let mut ack = self
            .lod_evict_ack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *ack < target {
            *ack = target;
        }
        self.lod_evict_done.notify_all();
    }
}

// Signal even if serve returns an error or unwinds; no game data is touched here.
struct Finished(Arc<Flags>);
impl Drop for Finished {
    fn drop(&mut self) {
        self.0.finished.store(true, Ordering::Release);
        self.0.export_ticks.interrupt();
    }
}

/// Work the window hands its server thread (`MinecraftServer.execute`).
type Task = Box<dyn FnOnce(&mut Game<'_>) + Send>;

type FarSource = Arc<dyn horizon_client::streaming::LodSource>;

/// A single lookup for this visit to a level. A busy server may answer
/// after CALL_TIMEOUT. Keep the receiver until it answers or we leave.
pub(super) struct LodRequest {
    pub(super) dim: Dim,
    reply: Receiver<Option<FarSource>>,
    retry_at: Instant,
}

impl LodRequest {
    fn poll(
        slot: &mut Option<Self>,
        dim: Dim,
        now: Instant,
        ask: impl FnOnce(Sender<Option<FarSource>>),
    ) -> Option<FarSource> {
        if let Some(pending) = slot
            && pending.dim == dim
        {
            match pending.reply.try_recv() {
                Ok(Some(source)) => {
                    *slot = None;
                    return Some(source);
                }
                Err(TryRecvError::Empty) => return None,
                // The level might not be installed yet. Limit retries only
                // after a miss, never replace a request still in flight.
                Ok(None) | Err(TryRecvError::Disconnected) => {
                    if now < pending.retry_at {
                        return None;
                    }
                }
            }
        }
        let (tx, reply) = channel();
        *slot = Some(Self {
            dim,
            reply,
            retry_at: now + Duration::from_millis(250),
        });
        ask(tx);
        None
    }
}

/// The window's handle on its server thread.
pub(super) struct Integrated {
    flags: Arc<Flags>,
    thread: Option<JoinHandle<()>>,
    emergency_save: Option<horizon_client::crash::EmergencySave>,
    tasks: Sender<Task>,
    /// The world's name (`level.dat`'s `LevelName`), for the pause menu.
    pub world_name: String,
    pub save_folder: String,
    pub rule_registry: Arc<horizon_client::gamerules::RuleRegistry>,
}
impl Integrated {
    /// If the server thread bumped `lod_evict_epoch` since the last acknowledgement,
    /// returns the target epoch for the window to clear and acknowledge.
    pub(super) fn pending_lod_eviction(&self) -> Option<u64> {
        let target = self.flags.lod_evict_epoch.load(Ordering::Acquire);
        if target == 0 {
            return None;
        }
        let already = *self
            .flags
            .lod_evict_ack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (already < target).then_some(target)
    }

    /// Acknowledge a far-terrain eviction epoch after `Game::clear_lod` has finished.
    pub(super) fn ack_lod_eviction(&self, target: u64) {
        let mut ack = self
            .flags
            .lod_evict_ack
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *ack < target {
            *ack = target;
        }
        self.flags.lod_evict_done.notify_all();
    }

    pub(super) fn poll_lod_source(
        &self,
        dim: Dim,
        pending: &mut Option<LodRequest>,
    ) -> Option<FarSource> {
        if self.stopped() {
            *pending = None;
            return None;
        }
        LodRequest::poll(pending, dim, Instant::now(), |tx| {
            self.post(move |game| {
                let _ = tx.send(game.lod_source_in(dim));
            });
        })
    }

    /// Queue every change, even if the currently published tree still has the requested state:
    /// an earlier update may be waiting for a busy server thread.
    fn queue_pregen_option(&self, enabled: bool) {
        let _ = self.tasks.send(Box::new(move |g| {
            use horizon_client::command::vanilla;
            if g.ui.dispatcher.0.find("pregen").is_some() != enabled {
                vanilla::set_horizon_commands(enabled);
                g.ui.dispatcher = super::chat::SessionDispatcher(std::sync::Arc::new(
                    vanilla::session_dispatcher(&g.level.rule_registry, &g.level.enabled_features),
                ));
                g.restore_native_commands();
                g.resend_commands_filtered();
            }
        }));
    }
    /// The generator of the server's level in `dimension`, once it has run.
    pub fn terrain(
        &self,
        dimension: &str,
    ) -> Option<Arc<horizon_client::vanillagen::VanillaTerrain>> {
        self.flags.terrain.lock().ok()?.get(dimension).cloned()
    }
    /// The world's station tables as the server installed them
    /// ([`Game::publish_world_stations`]), once it has.
    pub fn stations(&self) -> Option<Arc<horizon_client::stations::StationData>> {
        self.flags.stations.lock().ok()?.clone()
    }
    /// The server's load progress and chunk status map.
    pub fn load_view(&self) -> &Arc<horizon_client::level_loading::ServerLoadView> {
        &self.flags.load
    }
    /// The world's upgrade while the server opens it.
    pub fn upgrade(&self) -> &horizon_world::datafix::progress::UpgradeProgress {
        &self.flags.upgrade
    }
    pub fn smoothed_tick_ms(&self) -> f32 {
        f32::from_bits(self.flags.smoothed_tick_ms.load(Ordering::Relaxed))
    }
    /// Asks for the debug entries' server lines at `at`, or stops asking; `load_map` for the
    /// chunk statuses around it too.
    pub(super) fn request_debug(&self, at: Option<(Dim, [i32; 3])>, load_map: bool) {
        self.flags.request_debug(at, load_map);
    }
    /// The debug entries' server lines of the last tick, when they answer the current request.
    pub(super) fn debug(&self) -> super::debug_lines::ServerDebug {
        self.flags.debug_flags()
    }
    /// `MinecraftServer.isCurrentlySaving`.
    pub fn is_saving(&self) -> bool {
        self.flags.saving.load(Ordering::Relaxed)
    }
    /// `IntegratedServer.tickServer` skips the world while the game is paused.
    pub fn set_paused(&self, paused: bool) {
        let split = !self.flags.split_players.lock().unwrap().is_empty();
        self.flags.paused.store(paused && !split, Ordering::Relaxed);
    }
    /// Whether splitscreen players are joined: while any is, the game runs even behind a
    /// pause menu, so no window may stop ticking for one (`set_paused`, `pauses_game`).
    pub fn has_split_players(&self) -> bool {
        !self.flags.split_players.lock().unwrap().is_empty()
    }
    /// Splitscreen: `name` left; the game pauses again once every such player has. The owner's
    /// permissions it was given go with it (a LAN player could otherwise join under that name).
    pub fn leave_split(&self, name: &str) {
        let uuid = horizon_protocol::crypto::offline_uuid(name);
        self.flags
            .split_players
            .lock()
            .unwrap()
            .retain(|&u| u != uuid);
        self.call(move |g| {
            if let Some(host) = g.lan.as_mut() {
                host.hub.ops.remove(&uuid);
                host.hub.split_players.remove(&uuid);
            }
        });
    }
    /// Splitscreen: a connection through memory for another player on this machine, who gets
    /// the owner's permissions. `None` once the server has stopped.
    pub fn join_split(&self, name: &str) -> Option<horizon_protocol::connection::Pipe> {
        let uuid = horizon_protocol::crypto::offline_uuid(name);
        self.flags.split_players.lock().unwrap().push(uuid);
        self.flags.export_ticks.interrupt();
        let pipe = self
            .call(move |g| {
                let host = g.lan.as_mut()?;
                let owner = host.owner.as_ref()?.uuid;
                let level = host.hub.ops.get(&owner).copied().unwrap_or(0);
                host.hub.ops.insert(uuid, level);
                host.hub.split_players.insert(uuid);
                host.hub.lan.connect_local().ok()
            })
            .flatten();
        if pipe.is_none() {
            self.leave_split(name);
        }
        pipe
    }
    /// The window's render and simulation distances and its Entity Distance
    /// option, for the server to follow.
    pub fn set_distances(&self, render: i32, simulation: i32, entity: f32) {
        self.flags.render_distance.store(render, Ordering::Relaxed);
        self.flags
            .simulation_distance
            .store(simulation, Ordering::Relaxed);
        self.flags
            .entity_distance
            .store(entity.to_bits(), Ordering::Relaxed);
    }
    #[cfg(test)]
    pub(super) fn set_test_published(&self, port: u16) {
        self.flags.published.store(port, Ordering::Relaxed);
    }

    /// `IntegratedServer.getPort` while `isPublished`.
    pub fn published(&self) -> Option<u16> {
        Some(self.flags.published.load(Ordering::Relaxed)).filter(|&p| p != 0)
    }
    /// `executeBlocking`: run `f` on the server thread between two ticks and
    /// wait for its answer; `None` once the server has stopped, or when it has
    /// not answered within `CALL_TIMEOUT` (`f` still runs there later). The log
    /// tells the two apart.
    pub fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Game<'_>) -> T + Send + 'static,
    ) -> Option<T> {
        let (tx, rx) = sync_channel(1);
        self.tasks
            .send(Box::new(move |g| {
                let _ = tx.send(f(g));
            }))
            .ok()?;
        match rx.recv_timeout(CALL_TIMEOUT) {
            Ok(answer) => Some(answer),
            Err(RecvTimeoutError::Timeout) => {
                log::warn!(
                    "Horizon: the server thread did not answer within {} s (running: {}, \
                     autosaving: {}, smoothed tick {:.1} ms)",
                    CALL_TIMEOUT.as_secs(),
                    !self.stopped(),
                    self.is_saving(),
                    self.smoothed_tick_ms()
                );
                None
            }
            Err(RecvTimeoutError::Disconnected) => None,
        }
    }
    /// The original manual export clock remains available to declared native internals.
    #[allow(dead_code, reason = "native mods can declare this internal")]
    pub(super) fn export_clock(&self, active: bool) {
        if !active || self.flags.export_ticks.active().is_none() {
            self.flags.export_clock.store(active, Ordering::Release);
        }
    }

    /// Run a tick for a caller holding the original manual export clock.
    #[allow(dead_code, reason = "native mods can declare this internal")]
    pub(super) fn export_tick(&self) -> Result<()> {
        let flags = Arc::clone(&self.flags);
        self.call(move |game| {
            if !flags.export_clock.load(Ordering::Acquire) || flags.export_ticks.active().is_some()
            {
                return Err("the manual export clock is unavailable".to_owned());
            }
            if game.agent.hold_server {
                return Err("the integrated server is held".to_owned());
            }
            flags.run_tick(|| game.tick_for_export(&flags))
        })
        .ok_or("the server did not answer an export tick")??;
        Ok(())
    }

    /// `execute`: run `f` on the server thread between two ticks, without
    /// waiting for it. False once the server has stopped.
    pub fn post(&self, f: impl FnOnce(&mut Game<'_>) + Send + 'static) -> bool {
        self.tasks.send(Box::new(f)).is_ok()
    }
    /// [`Self::post`] for another thread to do later.
    pub(super) fn poster<F: FnOnce(&mut Game<'_>) + Send + 'static>(
        &self,
        f: F,
    ) -> impl FnOnce() + Send + use<F> {
        let tasks = self.tasks.clone();
        move || {
            let _ = tasks.send(Box::new(f));
        }
    }
    /// `IntegratedServer.halt(true)`: returns once the world is saved and let go.
    pub fn stop(mut self) -> Result<()> {
        self.halt()
    }
    /// Stop on the server thread; the window polls completion while drawing.
    pub fn request_stop(&self) {
        self.flags.request_stop();
    }
    pub fn stopped(&self) -> bool {
        self.thread
            .as_ref()
            .is_none_or(|thread| thread.is_finished())
    }
    fn halt(&mut self) -> Result<()> {
        self.request_stop();
        self.emergency_save.take();
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| "the integrated server panicked")?;
        }
        match self
            .flags
            .failure
            .lock()
            .map_err(|_| "server status poisoned")?
            .as_ref()
        {
            Some(error) => Err(error.clone().into()),
            None => Ok(()),
        }
    }
}
impl Drop for Integrated {
    fn drop(&mut self) {
        if let Err(error) = self.halt() {
            log::error!("Horizon: integrated server shutdown: {error}");
        }
    }
}

/// The server thread's side of the window's handle (`Game::serving`).
pub(super) struct Serving {
    flags: Arc<Flags>,
    tasks: Receiver<Task>,
    /// The window's profile.
    pub(super) owner: u128,
    /// Open to LAN or closed from inside a player's command, while the hub
    /// is out of its place: applied after the tick.
    pending: Option<Publish>,
    /// Where the load focus is and how far the player's chunks are.
    load: LoadPhase,
}
/// The part of `LevelLoadListener` after `prepareLevels`: `PrepareSpawnTask`'s
/// `LOAD_PLAYER_CHUNKS`.
#[derive(Default)]
struct LoadPhase {
    /// `updateFocus`: the spawn chunk, once the stage started.
    focus: Option<(i32, i32)>,
    /// `finish(LOAD_PLAYER_CHUNKS)`.
    done: bool,
}
impl Serving {
    /// The window's shared flags, for a region game to publish the F3 server values it holds.
    pub(in crate::game) fn debug_flags(&self) -> Arc<Flags> {
        Arc::clone(&self.flags)
    }

    /// The window reads this as `MinecraftServer.isCurrentlySaving`.
    pub(super) fn set_saving(&self, saving: bool) {
        self.flags.saving.store(saving, Ordering::Relaxed);
    }

    /// Drop the generators published for `dimensions` (`Integrated::terrain`): each reads its level's save.
    pub(in crate::game) fn forget_terrain(&self, dimensions: &[&str]) {
        if let Ok(mut terrains) = self.flags.terrain.lock() {
            terrains.retain(|dimension, _| !dimensions.contains(dimension));
        }
    }

    /// Ask the integrated window to drop its far-terrain `Lod` and pending `LodRequest`
    /// so shared `SaveDir` / native store handles are released before terrain erasure.
    pub(in crate::game) fn evict_client_lod(&self, timeout: Duration) -> bool {
        self.flags.evict_client_lod(timeout)
    }
}
impl Game<'_> {
    /// Hand the window the generator of the level in place (`Integrated::terrain`).
    fn publish_terrain(&self, flags: &Flags) {
        if let (Some(terrain), Ok(mut terrains)) = (self.end.locator(), flags.terrain.lock()) {
            terrains.insert(self.dim.id(), terrain);
        }
    }

    #[cfg(test)]
    pub(super) fn publish_terrain_for_test(&self) {
        if let Some(serving) = &self.serving {
            self.publish_terrain(&serving.flags);
        }
    }
}
enum Publish {
    Open(TcpListener, LanSettings),
    Close,
}

/// What the server thread hands the window once the world is open: its end
/// of the connection and the world's name, or why it failed.
type Ready = std::result::Result<(Pipe, String), OpenFailure>;

/// An integrated server loading its world: the window keeps drawing its
/// loading screen and joins once the server is ready, as vanilla's client
/// does while its server prepares (`Minecraft.doWorldLoad`), instead of
/// waiting for it frozen for the whole load.
pub(super) struct Starting {
    pub(super) handle: Integrated,
    ready: Receiver<Ready>,
    player: String,
    /// The save's folder in `saves/`, for the world icon once joined.
    folder: String,
    /// `Minecraft.doWorldLoad`'s `newWorld`: the loading screen stays 500 ms
    /// once the level is ready.
    new_world: bool,
    /// The load was in safe mode.
    safe_mode: bool,
    /// An existing world with data packs selected: a failed open offers safe mode.
    offers_safe_mode: bool,
}

/// The world to open and the player who owns it.
struct Launch {
    folder: String,
    rule_registry: Arc<horizon_client::gamerules::RuleRegistry>,
    name: Option<String>,
    seed: Option<i64>,
    creative: bool,
    create: Option<WorldOptions>,
    /// The window's profile: the only one let in until the world is open to
    /// the LAN, and the world's player.
    owner: u128,
    /// Its name, for the LAN's MOTD.
    player: String,
    /// The signed-in account's profile, fetched while the world loads.
    owner_profile: Option<Arc<OwnerProfile>>,
    /// Set when the datapack failure screen asked for safe mode.
    safe_mode: Option<SafeRetry>,
}

// Drop the provisional selection before releasing the lock, even if preparation
// fails before the server adopts the world.
struct SafeRetry {
    selection: super::dedicated::safe_mode::SafeMode,
    lock: horizon_client::save::SessionLock,
}

impl SafeRetry {
    fn begin(world: &std::path::Path, resources: &std::path::Path) -> Result<Self> {
        horizon_client::title::world_management::validate_world_folder(world)?;
        let lock = horizon_client::save::SessionLock::acquire(world)?;
        let selection = super::dedicated::safe_mode::SafeMode::singleplayer(world, resources)?;
        Ok(Self { selection, lock })
    }
}

impl Game<'_> {
    /// Only the owner window changes its integrated server's command tree. A remote
    /// server (or a splitscreen guest) keeps its own choice and permissions.
    pub(super) fn sync_pregen_option(&self) {
        let Some(server) = &self.integrated else {
            return;
        };
        let enabled = self.options.pregen || horizon_hooks::engine::pregen_command();
        // Check on the server, after earlier updates have run, so a later toggle
        // wins. Do not block the window when an unrelated setting changes.
        server.queue_pregen_option(enabled);
    }

    /// `Minecraft.hasSingleplayerServer`: a world of this window's own, run
    /// in the frame or on its server thread.
    pub(super) fn has_singleplayer_server(&self) -> bool {
        self.remote.is_none() || self.integrated.is_some()
    }
    /// `Minecraft.isMultiplayerServer`: on another's server, or a world of one's own open to the
    /// network.
    pub(super) fn is_multiplayer_server(&self) -> bool {
        !self.has_singleplayer_server() || self.is_published()
    }
    /// `IntegratedServer.isPublished`: the world is open to the network.
    pub(super) fn is_published(&self) -> bool {
        self.lan.is_some()
            || self
                .integrated
                .as_ref()
                .is_some_and(|s| s.published().is_some())
    }
    /// Splitscreen: players joined through memory play on while one opens a pause menu;
    /// the world keeps ticking for them (`set_paused`), so this window must keep ticking too.
    pub(super) fn has_split_players(&self) -> bool {
        self.integrated
            .as_ref()
            .is_some_and(|s| s.has_split_players())
    }
    /// `Minecraft.doWorldLoad`: start the server thread on the world; the
    /// window joins it through memory once it is ready (`poll_integrated_start`).
    pub(super) fn open_integrated(
        &mut self,
        folder: &str,
        name: Option<&str>,
        seed: Option<i64>,
        creative: bool,
        create: Option<&WorldOptions>,
    ) -> Result<()> {
        self.client_logging_out();
        if let Ok(mut swaps) = horizon_client::lan::handoff::SWAPS.lock() {
            swaps.clear();
        }
        horizon_client::command::vanilla::set_horizon_commands(
            self.options.pregen || horizon_hooks::engine::pregen_command(),
        );
        // `IntegratedServer.forceSynchronousWrites`.
        horizon_world::region::set_sync_chunk_writes(self.settings.file.bool("syncChunkWrites"));
        let auth = horizon_client::auth::current();
        let player = auth
            .as_ref()
            .map_or_else(|| self.options.player_name(), |a| a.name.clone());
        let new_world = create.is_some();
        let rule_registry = create.map_or_else(
            || Arc::new(crate::game::api_values::game_rule_registry()),
            |options| options.rules.registry().clone(),
        );
        // `IntegratedServer`'s constructor: `setSingleplayerProfile(minecraft.getGameProfile())`
        // — the signed-in account's own UUID. Only an offline start names its player by the
        // offline profile. The owner is the world's player, so a world without
        // `singleplayer_uuid` (a Realms download, `renameAndDropPlayer`) finds the owner's
        // `players/data/<uuid>.dat` instead of starting a new player.
        let owner = auth
            .as_ref()
            .map_or_else(|| offline_uuid(&player), |a| a.uuid);
        let world = std::env::current_dir()?.join("saves").join(folder);
        // Before anything reads the world's selection, on either side.
        let safe = self
            .title
            .as_mut()
            .is_some_and(|title| title.take_safe_mode(folder));
        let safe_mode = if safe {
            match SafeRetry::begin(&world, &self.options.resources) {
                Ok(retry) => Some(retry),
                Err(error) => {
                    log::warn!("Failed to open {folder} in safe mode: {error}");
                    if let Some(title) = self.title.as_mut() {
                        title.show_datapack_failure(folder, true);
                    }
                    self.perf.cancel_world_opening();
                    return Ok(());
                }
            }
        } else {
            None
        };
        let offers_safe_mode = !new_world && {
            let packs = super::pack_finders::data_repository(&world, &self.options.resources, &[]);
            let saved = horizon_client::save::data_pack_selection(&world);
            let features = horizon_client::save::Level::read(&world)
                .map(|l| l.enabled_features)
                .unwrap_or_default();
            !horizon_client::datapack::enabled_ids_with_below(saved.as_ref(), &packs, &features)
                .0
                .is_empty()
        };
        let launch = Launch {
            safe_mode,
            rule_registry: rule_registry.clone(),
            folder: folder.to_owned(),
            name: name.map(str::to_owned),
            seed,
            creative,
            create: create.cloned(),
            owner,
            player: player.clone(),
            owner_profile: auth.as_ref().map(|a| {
                let id = a.uuid;
                Arc::new(OwnerProfile::new(move || {
                    horizon_client::skins::fetch_own_properties(id)
                        .into_iter()
                        .map(|(name, value, signature)| {
                            horizon_protocol::packets::login::Property {
                                name,
                                value,
                                signature,
                            }
                        })
                        .collect()
                }))
            }),
        };
        let mut options = self.options.clone();
        // A server without a console: no local player, no window, no control socket.
        // Compatibility for gameplay checks outside startup/world loading.
        options.dedicated = Some(Vec::new());
        options.execution_role = ExecutionRole::IntegratedServer;
        options.control = None;
        options.benchmark = None;
        options.frames = None;
        options.world_frames = None;
        options.report = None;
        options.server = None;
        options.world = None;
        self.join_world_rest()?;
        // The window plays against the world's own biome table (its chunks
        // carry the packs' ids past the built-in list, `set_registries`
        // names them through it), as the server thread's copy does.
        let enabled_features = horizon_client::save::Level::read(&world)
            .map(|l| l.enabled_features)
            .unwrap_or_default();
        self.world_biomes = Some(super::world_loading::packed_biomes(
            &world,
            &self.options.resources,
            self.res.biomes(),
            &enabled_features,
            &self.pack.additional_data,
        ));
        self.world_biomes_base = self.world_biomes.clone();
        let (res, pack, settings, command_harness_scheduled_tick_range) = (
            self.res.clone(),
            self.pack.clone(),
            self.settings.clone(),
            self.command_harness_scheduled_tick_range,
        );
        horizon_client::parallel::set_setting(settings.horizon.parallel_tick);
        let flags = Arc::new(Flags::default());
        flags
            .render_distance
            .store(settings.render_distance, Ordering::Relaxed);
        flags
            .simulation_distance
            .store(settings.simulation_distance, Ordering::Relaxed);
        flags
            .entity_distance
            .store(settings.entity_distance.to_bits(), Ordering::Relaxed);
        // The server's rule, before it ticks: from here on this window keeps it current
        // (game.rs, each frame).
        self.apply_pvp_legacy_rules();
        let (ready_tx, ready) = channel();
        let (tasks, server_tasks) = channel();
        let server_flags = flags.clone();
        let run_server = move |_: &()| {
            let _finished = Finished(server_flags.clone());
            // MinecraftServer.spin's Thread.setPriority(8).
            horizon_threads::favour_current();
            // A core of its own, its SMT sibling left empty, while it runs.
            let _core = take_server_core();
            let result = serve(
                &res,
                pack,
                options,
                settings,
                launch,
                command_harness_scheduled_tick_range,
                server_flags.clone(),
                server_tasks,
                &ready_tx,
            );
            if let Err(e) = result {
                log::error!("Horizon: integrated server: {e}");
                *server_flags.failure.lock().unwrap() = Some(e.to_string());
                let _ = ready_tx.send(Err(OpenFailure::classify(e)));
            }
        };
        // Production installations are process-wide. A test installation is scoped
        // to its owning thread; the real server thread must inherit that snapshot.
        #[cfg(test)]
        let run_server = mod_api::testing::inherit_mods(run_server);
        let thread = std::thread::Builder::new()
            .name(horizon_client::crash::INTEGRATED_SERVER_THREAD.into())
            .stack_size(server_thread_stack())
            .spawn(move || run_server(&()))?;
        let emergency_flags = flags.clone();
        let server_id = thread.thread().id();
        let emergency_save = horizon_client::crash::on_emergency_save(move || {
            emergency_flags.emergency_save(server_id, Duration::from_secs(30));
        });
        let handle = Integrated {
            emergency_save: Some(emergency_save),
            flags,
            thread: Some(thread),
            tasks,
            world_name: String::new(),
            save_folder: folder.to_owned(),
            rule_registry,
        };
        self.integrated_starting = Some(Starting {
            handle,
            ready,
            player,
            folder: folder.to_owned(),
            new_world,
            safe_mode: safe,
            offers_safe_mode,
        });
        // Harnesses, control scripts and runs without a window go on with the world open.
        if self.window.is_none() || super::synchronous_startup(&self.options) {
            while self.integrated_starting.is_some() {
                self.poll_integrated_start()?;
                if self.integrated_starting.is_some() {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
        Ok(())
    }

    /// The starting server's answer, polled each frame: joined once it is ready.
    pub(super) fn poll_integrated_start(&mut self) -> Result<()> {
        if self.integrated_starting.is_none() {
            return Ok(());
        }
        self.tick_load_progress();
        let Some(starting) = &self.integrated_starting else {
            return Ok(());
        };
        let (pipe, world_name) = match starting.ready.try_recv() {
            Ok(Ok(ready)) => ready,
            Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(()),
            // FileFixerProgressScreen's Cancel: the upgrade stopped, back to the title.
            Ok(Err(_)) if starting.handle.upgrade().is_canceled() => {
                self.integrated_starting = None;
                self.perf.cancel_world_opening();
                return Ok(());
            }
            Ok(Err(e)) => {
                let Some(failed) = self.integrated_starting.take() else {
                    return Ok(());
                };
                return self.open_failed(failed, e);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.integrated_starting = None;
                return Err("the integrated server stopped".into());
            }
        };
        let Some(Starting {
            mut handle,
            player,
            folder,
            new_world,
            ..
        }) = self.integrated_starting.take()
        else {
            return Ok(());
        };
        handle.world_name = world_name;
        self.server_packs_world_pack(&folder);
        self.connect_local(pipe, &player)?;
        // `Minecraft.doWorldLoad`'s join end: the friends presence status
        // posts at the next tick instead of the long fallback interval.
        horizon_client::social::try_update_presence();
        if let Some(r) = self.remote.as_mut() {
            // `new LevelLoadTracker(newWorld ? 500L : 0L)`.
            r.level_load = horizon_client::level_loading::LevelLoadTracker::new(if new_world {
                horizon_client::level_loading::LEVEL_LOAD_CLOSE_DELAY_MS
            } else {
                0
            });
        }
        // IntegratedServer.getWorldScreenshotFile: the client grabs the frame
        // the Select World list shows, and needs the save folder for it.
        self.world_icon = Some(WorldIcon {
            path: std::env::current_dir()?
                .join("saves")
                .join(&folder)
                .join("icon.png"),
            last_attempt: None,
        });
        self.integrated = Some(handle);
        self.release_after_join = Some(Instant::now());
        Ok(())
    }

    /// `WorldOpenFlows.openWorldLoadLevelStem`'s failure: the datapack failure screen, or
    /// its safe mode's own. Any other `error` is told on the title, which stays open; a run
    /// without a title fails with it.
    fn open_failed(&mut self, failed: Starting, error: OpenFailure) -> Result<()> {
        let offered = failed.safe_mode
            || (failed.offers_safe_mode && matches!(error, OpenFailure::DataPacks(_)));
        if !offered {
            // A harness's `--world` run ends with the error.
            let harness = self.options.world.is_some() && super::synchronous_startup(&self.options);
            let Some(title) = self.title.as_mut().filter(|_| !harness) else {
                return Err(error.into());
            };
            log::warn!("The world does not open: {error}");
            let reason = error.to_string();
            title.world_failed_to_open(reason.clone());
            self.world_refused = Some(reason);
            self.perf.cancel_world_opening();
            return Ok(());
        }
        if self.title.is_none() && self.window.is_none() {
            return Err(error.into());
        }
        log::warn!(
            "Failed to load level data or datapacks, can't proceed with server load: {error}"
        );
        self.perf.cancel_world_opening();
        if self.title.is_none() {
            let saves = std::env::current_dir()?.join("saves");
            let title = self
                .new_title(saves)
                .with_user(|| self.options.player_name());
            self.show_title(title);
        }
        if let Some(title) = self.title.as_mut() {
            title.show_datapack_failure(&failed.folder, failed.safe_mode);
        }
        Ok(())
    }

    /// `PrepareSpawnTask`'s `LOAD_PLAYER_CHUNKS`, reported to the window's
    /// loading screen: the focus moves to the spawn chunk when the stage
    /// starts, the 7x7 chunks around it count as they are ready, and the
    /// status map around the focus follows (`ChunkLoadStatusView.get`).
    pub(super) fn publish_load_view(&mut self) {
        let Some(serving) = self.serving.as_mut() else {
            return;
        };
        if serving.load.done {
            return;
        }
        let view = serving.flags.load.clone();
        let focus = match serving.load.focus {
            Some(focus) => focus,
            None => {
                let Some(spawn) = self.spawn else { return };
                let focus = ((spawn.x.floor() as i32) >> 4, (spawn.z.floor() as i32) >> 4);
                view.start(Stage::LoadPlayerChunks, PLAYER_CHUNKS);
                serving.load.focus = Some(focus);
                focus
            }
        };
        let ready = (-3..=3)
            .flat_map(|dz| (-3..=3).map(move |dx| (focus.0 + dx, focus.1 + dz)))
            .filter(|&(x, z)| self.streaming.is_lit(x, z))
            .count();
        view.update(Stage::LoadPlayerChunks, ready, PLAYER_CHUNKS);
        let diameter = STATUS_RADIUS * 2 + 1;
        view.set_status(
            (0..diameter)
                .flat_map(|x| (0..diameter).map(move |z| (x, z)))
                .map(|(x, z)| {
                    self.streaming.latest_status(
                        &self.world,
                        focus.0 + x - STATUS_RADIUS,
                        focus.1 + z - STATUS_RADIUS,
                    )
                })
                .collect(),
        );
        if ready == PLAYER_CHUNKS {
            view.finish(Stage::LoadPlayerChunks);
            if let Some(serving) = self.serving.as_mut() {
                serving.load.done = true;
            }
        }
    }

    /// `LevelLoadingScreen.tick`'s easing of the server's progress, every 50 ms
    /// of wall time (the starting server has no client tick yet).
    pub(super) fn tick_load_progress(&mut self) {
        let view = match (&self.integrated_starting, &self.integrated) {
            (Some(s), _) => s.handle.load_view().clone(),
            (None, Some(i)) => i.load_view().clone(),
            _ => return,
        };
        let now = Instant::now();
        let at = self.loading_progress_at.get_or_insert(now);
        let steps = (now.duration_since(*at).as_millis() / 50).min(20) as u32;
        *at += Duration::from_millis(u64::from(steps) * 50);
        if now.duration_since(*at) > Duration::from_secs(1) {
            *at = now;
        }
        for _ in 0..steps {
            self.loading_progress = horizon_client::level_loading::smooth(
                self.loading_progress,
                view.server_progress(),
            );
        }
    }

    /// The server thread's loop (`MinecraftServer.runServer`): 20 ticks a
    /// second, the world held while the window is paused.
    fn run_integrated(
        &mut self,
        mut launch: Launch,
        flags: Arc<Flags>,
        tasks: Receiver<Task>,
        ready: &Sender<Ready>,
        opening: Opening,
    ) -> Result<()> {
        let result = self.run_server_lifecycle(false, |game, startup_began| {
            *startup_began = true;
            game.run_integrated_inner(&mut launch, flags, tasks, ready, opening)
        });
        self.finish_server_capture();
        result
    }

    fn run_integrated_inner(
        &mut self,
        launch: &mut Launch,
        flags: Arc<Flags>,
        tasks: Receiver<Task>,
        ready: &Sender<Ready>,
        opening: Opening,
    ) -> Result<()> {
        if let Err(error) = self.integrated_open(launch, &flags, tasks, ready, opening) {
            // Shutdown saves even on failed init. Never save a provisional selection
            // into level.dat. The retry guard restores the file after shutdown.
            if launch.safe_mode.is_some() {
                self.world_adopted = false;
            }
            return Err(error);
        }
        if let Some(retry) = launch.safe_mode.take() {
            retry.selection.keep(self);
        }
        // Test-only: the dedicated scene queues `tick freeze` before the first tick; here no tick may run
        // before the script's own freeze, or the world spawns mobs from an unsynced level random.
        #[cfg(feature = "state-digest")]
        if std::env::var_os("HORIZON_STATE_DIGEST_FREEZE").is_some_and(|v| v == "1") {
            self.clock.set_frozen(true);
        }
        // The server thread's `server_started` site, before the tick loop.
        self.native_lifecycle_world_ready();
        if let (Some(script), Some(output)) = (
            std::env::var_os("HORIZON_COMMAND_SCRIPT"),
            std::env::var_os("HORIZON_COMMAND_OUTPUT"),
        ) {
            // The script owns the clock: connection setup and terrain loading
            // cannot add wall-clock-dependent world ticks to oracle output.
            return self.run_command_harness(script.as_ref(), output.as_ref());
        }
        let slow_ms = self
            .options
            .spikes
            .unwrap_or(super::dedicated::SLOW_TICK_MS);
        self.profile
            .server
            .get_or_insert_with(|| capture::ServerSide::new(slow_ms));
        self.integrated_tick_loop(&flags)
    }

    /// Whether the window asked this server to stop: the player quit, or a crash wants the world
    /// saved. The startup wait ends and the tick loop's ordinary teardown follows.
    pub(super) fn integrated_stop_requested(&self) -> bool {
        self.serving
            .as_ref()
            .is_some_and(|serving| serving.flags.stop.load(Ordering::Acquire))
    }

    fn integrated_tick_loop(&mut self, flags: &Flags) -> Result<()> {
        let mut next = Instant::now();
        let mut was_paused = false;
        let mut was_lockstep = false;
        while !flags.stop.load(Ordering::Acquire) {
            self.run_tasks(flags);
            if flags.stop.load(Ordering::Acquire) {
                break;
            }
            if let Some(clock) = flags.export_ticks.active() {
                was_lockstep = true;
                if !self.run_export_turn(flags, &clock) {
                    break;
                }
                continue;
            }
            if std::mem::take(&mut was_lockstep) {
                // Time wall-clock scheduling from the release of the export clock.
                next = Instant::now();
                was_paused = false;
            }
            if self.agent.hold_server {
                // Keep servicing control requests so the fixture can release the barrier.
                // Unlike /tick freeze, no player's queued packets are applied here.
                self.wait_for_next_server_tick(&mut next, true);
                continue;
            }
            self.server_tick_deadline = Some(next + self.clock.tick_duration());
            let export_clock = flags.export_clock.load(Ordering::Acquire);
            let paused = export_clock || flags.paused.load(Ordering::Relaxed);
            let ticked = flags.run_tick(|| {
                #[cfg(test)]
                if flags.fail_tick.swap(false, Ordering::Relaxed) {
                    self.level.name = "saved after integrated tick panic".into();
                    panic!("integrated tick fixture");
                }
                if paused && !was_paused && !export_clock {
                    // IntegratedServer.tickServer: the tick the game pauses saves
                    // everything (saveEverything, without flushing), as an
                    // autosave does.
                    log::info!("Saving and pausing game...");
                    self.save_on_pause();
                }
                was_paused = paused;
                if paused {
                    // IntegratedServer.tickPaused: only the connections run,
                    // then every player counts Time with World Open.
                    self.tick_server_measured(true)?;
                    if !export_clock {
                        self.award_paused_world_time();
                    }
                } else {
                    self.follow_distances(flags);
                    let cpu = horizon_client::spans::thread_cpu();
                    let started = Instant::now();
                    self.tick_server_measured(false)?;
                    // MinecraftServer.tickServer's tick times, for /tick query.
                    self.clock.record(started.elapsed());
                    // Parallel Tick's Auto decides here, between ticks, how the next one runs.
                    let on_cpu = horizon_client::spans::thread_cpu().zip(cpu);
                    horizon_client::parallel::after_tick(
                        started.elapsed().as_secs_f32() * 1000.0,
                        on_cpu.map(|(end, start)| (end - start).as_secs_f32() * 1000.0),
                    );
                    self.debug_charts.log_tick(started, started.elapsed());
                    flags.smoothed_tick_ms.store(
                        self.debug_charts.smoothed_tick_ms.to_bits(),
                        Ordering::Relaxed,
                    );
                    self.publish_terrain(flags);
                }
                Ok(())
            });
            if ticked.is_err() {
                break;
            }
            self.apply_publish();
            self.publish_load_view();
            self.wait_for_next_server_tick(&mut next, paused);
        }
        let failure = flags.failure.lock().unwrap().clone();
        if let Some(error) = failure {
            let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.finish_server_capture();
            }));
            if let Err(payload) = finished {
                log::error!(
                    "Horizon: the server capture could not be closed after the crash: {}",
                    super::dedicated::panic_message(payload.as_ref())
                );
            }
            self.tick_loop_crashed = true;
            let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.stop_after_crash(&error)
            }));
            match stopped {
                Ok(Ok(())) => {}
                Ok(Err(e)) => log::error!("Horizon: crash shutdown: {e}"),
                Err(payload) => {
                    log::error!(
                        "Horizon: crash shutdown panicked: {}",
                        super::dedicated::panic_message(payload.as_ref())
                    );
                    self.settle_interrupted_players();
                }
            }
            return Err(error.into());
        }
        self.finish_server_capture();
        Ok(())
    }

    /// After the level of `dim` ticked: the window's debug entries' server
    /// lines, when they want them from this level.
    pub(super) fn publish_server_debug(&self, dim: Dim) {
        let flags = self
            .serving
            .as_ref()
            .map(Serving::debug_flags)
            .or_else(|| self.serving_flags.clone());
        let Some(flags) = flags else {
            return;
        };
        let want = flags.debug_at.lock().ok().and_then(|w| *w);
        let Some((at, feet, load_map)) = want else {
            return;
        };
        if at != dim {
            return;
        }
        let key = (feet[0] >> 4, feet[2] >> 4);
        let holds = self.world.chunks.contains_key(&key);
        if !holds {
            let owner = self
                .regions
                .link
                .as_ref()
                .and_then(|link| link.shared.map.owner_of_chunk(key).map(|o| (o.id, link.id)));
            if self.regions.worker {
                // An owning region publishes the unloaded fallback for its own unloaded chunk;
                // any other worker leaves the response to the game that owns it.
                if !owner.is_some_and(|(owner, mine)| owner == mine) {
                    return;
                }
            } else if owner.is_some()
                || self
                    .regions
                    .resident
                    .get(&dim)
                    .is_some_and(|set| set.shared.map.owner_of_chunk(key).is_some())
            {
                // A resident region owns this chunk: it publishes loaded or unloaded values.
                return;
            }
        }
        let lines = self.server_debug_lines(feet, load_map);
        let current = flags
            .debug_at
            .lock()
            .ok()
            .and_then(|want| want.map(|(dim, feet, _)| (dim, feet)));
        if current != Some((dim, feet)) {
            return;
        }
        if let Ok(mut debug) = flags.debug.lock() {
            *debug = lines;
        }
    }

    /// The integrated server's world open: `run_integrated`'s segment
    /// from `load_world` through `settle_spawn`, whole so its failures are
    /// one open failure (`WorldOpenFailed`, the engine's own error text).
    fn integrated_open(
        &mut self,
        launch: &Launch,
        flags: &Arc<Flags>,
        tasks: Receiver<Task>,
        ready: &Sender<Ready>,
        opening: Opening,
    ) -> Result<()> {
        // The mods' server configs, read before the server starts.
        if let Ok(dir) = std::env::current_dir() {
            self.native_configs_server_start(&dir.join("saves").join(&launch.folder), false);
            // Services.create(gameDirectory): the integrated server's and
            // its LAN guests' nameToIdCache, which their joins fill.
            super::dedicated::load_integrated_user_cache(&dir);
        }
        let prepared = self.prepare_early_game_rules(opening.world?)?;
        self.native_server_about_to_start(false);
        // An integrated server has no server.properties: the built-in handler answers.
        self.gather_permission_nodes("");
        self.native_server_starting(false);
        self.native_lifecycle_open_started();
        // `load_world`, with the world `serve` started preparing.
        startup::time("server.wait_rest", || self.join_world_rest())?;
        self.perf.world_opening();
        let open_step = startup::step("server.open_world");
        self.finish_open_world_with_sync(prepared, opening.sync)?;
        drop(open_step);
        let saved = Box::new(self.level.clone());
        // IntegratedServer runs the server mods; the window the client mods.
        startup::time("server.start_mods", || self.start_mods());
        self.refresh_loop_context()?;
        // Math.max(2, options.renderDistance): past vanilla's 32 when the
        // window's render distance is (Horizon's options go to 64).
        let view_distance = self.settings.render_distance.max(2);
        let config = HubConfig {
            allow_flight: true,
            default_game_mode: self.level.mode(),
            // Only the owner until it is opened to the LAN.
            guest_commands: false,
            // `IntegratedServer.forceGameMode` starts true.
            force_game_mode: true,
            hardcore: self.level.hardcore,
            view_distance,
            simulation_distance: self.settings.simulation_distance.max(2),
            dimension: self.dim.id().to_owned(),
            levels: self.level_shapes.clone(),
            level_seeds: self.levels.runtime.seeds(),
            seed: self.level.seed,
            max_players: MAX_PLAYERS,
            // No player of its own: the hub runs without a host.
            integrated: true,
        };
        let owner = launch.owner;
        let published = flags.clone();
        let local_players = flags.clone();
        let online = horizon_client::lan::OnlineMode::lan();
        // Services.profileKeySignatureValidator: the integrated server checks its players'
        // chat keys against the services' keys, so signed chat stays signed when the world
        // is opened to the LAN. IntegratedServer keeps MinecraftServer.enforceSecureProfile's
        // false: unsigned chat is still relayed. Offline, no login is the account's profile,
        // so no chat key could validate and nothing is fetched.
        let secure_chat = online.is_some().then(|| {
            Arc::new(horizon_client::lan::SecureChat::new(false, || {
                use horizon_server_files::profiles;
                profiles::fetch_profile_key_keys(&profiles::discovery_url()).unwrap_or_else(|e| {
                    log::error!("{e}");
                    Vec::new()
                })
            }))
        });
        let net = NetConfig {
            // No network until it is opened to the LAN; the memory connection
            // is not compressed (`Connection.isMemoryConnection`).
            listen: false,
            online,
            secure_chat,
            // Registered local seats share this computer; the vanilla LAN capacity still
            // applies to other connections when the world is published.
            bypasses_limit: Some(Arc::new(move |uuid| {
                local_players.split_players.lock().unwrap().contains(&uuid)
            })),
            gate: Some(Arc::new(move |address, uuid, _| {
                refused(
                    uuid == owner,
                    published.published.load(Ordering::Relaxed) != 0,
                    published.split_players.lock().unwrap().contains(&uuid),
                    address == horizon_client::lan::conn::MEMORY_ADDRESS,
                )
                .then(|| translatable("multiplayer.disconnect.not_whitelisted", &[]))
            })),
            levels: self.level_shapes.clone(),
            owner_profile: launch.owner_profile.clone(),
            // `IntegratedServer.getSingleplayerProfile`: the window's own player logs in
            // through memory as the account's profile, whatever the hello says.
            singleplayer_profile: Some((launch.player.clone(), owner)),
            // IntegratedServer.initServer: the MOTD names the owner and the world.
            ..NetConfig::lan(
                0,
                format!("{} - {}", launch.player, self.level.name),
                MAX_PLAYERS,
            )
        };
        let settings = LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: true,
        };
        startup::time("server.lan_host", || self.lan_host(settings, net, config))?;
        let commands = self.allow_commands();
        {
            let host = self
                .lan
                .as_mut()
                .ok_or("the integrated server did not start")?;
            // The owner is an operator when the world allows commands
            // (`IntegratedPlayerList`, `MinecraftServer.getProfilePermissions`).
            host.hub.ops.insert(owner, if commands { 4 } else { 0 });
            host.hub.singleplayer_owner = Some(owner);
            host.owner = Some(Owner {
                uuid: owner,
                saved: Some(saved),
            });
        }
        self.serving = Some(Serving {
            flags: flags.clone(),
            tasks,
            owner,
            pending: None,
            load: LoadPhase::default(),
        });
        self.publish_world_stations();
        // PlayerList.placeNewPlayer caches the owner's profile before any
        // chunk loads, so a legacy owner name of theirs converts to their
        // UUID (`convertMobOwnerIfNecessary` checks the cache first).
        horizon_client::save::note_known_player(&launch.player, owner);
        // MinecraftServer.prepareLevels: the saved tickets' chunks load; the
        // player's chunks come after.
        let view = &flags.load;
        view.start(Stage::LoadInitialChunks, 0);
        startup::time("server.prepare_levels", || self.prepare_levels())?;
        view.finish(Stage::LoadInitialChunks);
        let settle = |game: &mut Self| {
            // `MinecraftServer.setInitialSpawn` on an uninitialized level (its
            // spawn not yet saved): `PREPARE_GLOBAL_SPAWN` opens the search
            // `settle_spawn` runs, and its start is logged as vanilla's is.
            if game.level.spawn.is_none() {
                view.start(Stage::PrepareGlobalSpawn, 0);
            }
            startup::time("server.settle_spawn", || game.settle_spawn())
        };
        // A retry can still fail while finding spawn. Keep the failure screen
        // reachable until then, before handing the window its connection.
        let retry = launch.safe_mode.is_some();
        if retry {
            settle(self)?;
            #[cfg(test)]
            if std::env::var("HORIZON_DATAPACK_FAILURE_CHILD").as_deref() == Ok("late") {
                return Err("safe mode failed after preparing spawn".into());
            }
        }
        // The local login timer starts with the connection. Don't start it while
        // saved tickets are still loading and the client has no pipe to use.
        let pipe = self
            .lan
            .as_ref()
            .ok_or("the integrated server did not start")?
            .hub
            .lan
            .connect_local()?;
        let _ = ready.send(Ok((pipe, self.level.name.clone())));
        if !retry {
            settle(self)?;
        }
        Ok(())
    }

    /// `MinecraftServer.stopServer`: the players are saved and sent away,
    /// then the world is saved.
    pub(super) fn stop_integrated(&mut self, crashed: bool) -> Result<()> {
        self.land_residents();
        // The integrated server's nameToIdCache goes with the server.
        super::dedicated::clear_user_cache();
        // Abort background terrain generation/decoration on shutdown, matching vanilla behavior.
        self.streaming.abort_generation();
        // The close request: lifecycle observation stops.
        self.native_lifecycle.begin_close();
        self.native_configs_server_stop();
        self.native_players_leaving();
        // teardownPublishedState, PlayerList.removeAll (owner and guests, after a crash
        // too) and the shutdown kick, shared with the dedicated stop; the players are
        // saved before the world, and no player's file after it.
        let has_remote_guests = self.remove_all_players(true);
        if has_remote_guests {
            std::thread::sleep(Duration::from_millis(50));
        }
        self.finish_server_save(crashed)
    }
}

/// What the world options screen shows of an integrated server.
#[derive(Clone, Copy, Debug)]
pub(super) struct ServerOptions {
    pub default_mode: i32,
    /// The owner's own game mode.
    pub personal_mode: i32,
    pub cheats: bool,
    pub difficulty: u8,
    pub hardcore: bool,
    pub difficulty_locked: bool,
    pub port: Option<u16>,
    pub guest_commands: bool,
    pub force: bool,
}

/// The server thread's side.
impl Game<'_> {
    /// Hands the window this server's station tables, as the world's packs
    /// made them: the window runs the server and lists its own recipes, but
    /// it never loads the world's packs itself.
    pub(in crate::game) fn publish_world_stations(&self) {
        if let Some(serving) = &self.serving
            && let Ok(mut stations) = serving.flags.stations.lock()
        {
            *stations = self.world_tables.as_ref().map(|t| t.stations.clone());
        }
    }
    /// IntegratedServer.teardownPublishedState, also reached when a shutdown
    /// callback unwinds before the normal stop path can retire the server.
    pub(in crate::game) fn stop_serving(&mut self) {
        if let Some(s) = self.serving.take() {
            s.flags.published.store(0, Ordering::Relaxed);
        }
        // What a mod switched on for this server (packet counting, mob sampling) ends with it.
        self.stop_mod_diagnostics();
    }

    /// Whether this game is an integrated server's.
    pub(super) fn serving(&self) -> bool {
        self.serving.is_some()
    }
    /// The window's agent runs a command as single player's console does
    /// (`as_console`, as without a server thread): as the world's owner, in
    /// the owner's level, at the owner permission level. The feedback goes to
    /// the owner's chat and is returned.
    pub(super) fn owner_console_command(&mut self, command: &str) -> Vec<String> {
        // Test-only, as on the dedicated console: sync the randoms on this server thread, in the owner's level.
        #[cfg(feature = "state-digest")]
        if let Some(rest) = command.trim_start_matches('/').strip_prefix("digest-sync")
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            let args: Vec<&str> = rest.split_whitespace().collect();
            // The owner's level is the one to sync. It must be the level in place: syncing any other one, or
            // the level in place after a failed switch, would report success for the wrong level.
            let owner = self.serving.as_ref().map(|s| s.owner);
            let owner_dim = self.lan.as_ref().and_then(|h| {
                h.hub
                    .guests
                    .iter()
                    .find(|g| Some(g.uuid) == owner)
                    .map(|g| g.dimension)
            });
            let Some(owner_dim) = owner_dim else {
                return vec!["digest-sync: the owner is not in the world yet".to_owned()];
            };
            if super::Dim::from_id(&owner_dim) != self.dim {
                return vec![format!(
                    "digest-sync: the owner is in {owner_dim}, not the level in place; nothing changed"
                )];
            }
            return vec![match self.state_digest_sync(&args) {
                Ok(()) => {
                    self.state_digest_rank_joins();
                    "digest-sync done".to_owned()
                }
                Err(e) => format!("digest-sync: {e}"),
            }];
        }
        let Some(owner) = self.serving.as_ref().map(|s| s.owner) else {
            return Vec::new();
        };
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(g) = host.hub.guests.iter().find(|g| g.uuid == owner && g.placed) {
            let conn = g.conn;
            // Commands.performCommand runs in the player's level.
            let (back, theirs) = (self.dim, super::Dim::from_name(g.dimension));
            let entered = theirs == back || self.enter_level(theirs).is_ok();
            if entered && let Some(swap) = self.enter_guest_in_dimension(conn, back) {
                let command = command.strip_prefix('/').unwrap_or(command).to_owned();
                let lines = self.in_entered_turn(swap, |game| {
                    game.as_console(|g| {
                        g.chat_capture = Some(Vec::new());
                        // A command a native mod registered goes to the mods
                        // first, as the owner's own chat does (the console is
                        // level 4, so every registered usage is allowed).
                        if !g.perform_native_command(conn, 4, command.trim()) {
                            g.run_command(&command);
                        }
                        g.chat_capture.take().unwrap_or_default()
                    })
                });
                if let Some(host) = self.lan.as_mut() {
                    host.hub.sync_all_effects();
                }
                // A teleport into another level happens before its feedback is
                // sent, and what the command earned is announced before it too.
                self.run_level_teleports();
                self.announce_guest_advancements();
                for line in lines {
                    out.push(line.plain());
                    if let Some(host) = self.lan.as_ref() {
                        host.hub.send_to(
                            conn,
                            &horizon_protocol::packets::play::Clientbound::SystemChat(
                                horizon_protocol::packets::play::SystemChat {
                                    content: horizon_client::lan::data::component_nbt(
                                        &line.component(),
                                    ),
                                    overlay: false,
                                },
                            ),
                        );
                    }
                }
                self.send_admin_feedback(Some(conn));
            }
            if theirs != back
                && let Err(e) = self.enter_level(back)
            {
                log::error!("could not reopen {}: {e}", back.id());
            }
        }
        out
    }

    /// Run `f` with the owner's level in place (the server holds one per
    /// dimension), then put back the level that was.
    pub(super) fn in_owner_level<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let owner = self.serving.as_ref().map(|s| s.owner);
        let dim = self.lan.as_ref().and_then(|h| {
            let g = h.hub.guests.iter().find(|g| Some(g.uuid) == owner)?;
            Some(super::Dim::from_name(g.dimension))
        });
        let back = dim.and_then(|d| self.enter_command_level(d));
        let out = f(self);
        if let Some(back) = back {
            self.enter_command_level(back);
        }
        out
    }

    /// The window's requests, between two ticks.
    fn run_tasks(&mut self, flags: &Flags) {
        let tasks: Vec<Task> = match &self.serving {
            Some(s) => s.tasks.try_iter().collect(),
            None => return,
        };
        for task in tasks {
            if !self.run_task(flags, task) {
                break;
            }
        }
    }

    fn run_task(&mut self, flags: &Flags, task: Task) -> bool {
        task(self);
        if flags.stop.load(Ordering::Acquire) {
            return false;
        }
        self.apply_publish();
        true
    }
    /// `IntegratedServer.getPort` while published.
    pub(super) fn published_port(&self) -> Option<u16> {
        let s = self.serving.as_ref()?;
        Some(s.flags.published.load(Ordering::Relaxed)).filter(|&p| p != 0)
    }
    /// `IntegratedServer.publishServer`: listen on `settings.port` (0 picks
    /// one) and announce the world. The socket is bound at once so a busy
    /// port fails here; the hub starts listening once it is at hand.
    pub(super) fn publish(&mut self, settings: LanSettings) -> std::result::Result<u16, String> {
        if self.options.developer_single_player || self.options.agent_session.is_some() {
            return Err(horizon_client::lang::get(
                "horizon.developer_offline.single_player",
            ));
        }
        let Some(s) = self.serving.as_mut() else {
            return Err("not an integrated server".into());
        };
        if s.flags.published.load(Ordering::Relaxed) != 0 {
            return Err("already published".into());
        }
        let listener = Lan::bind(None, settings.port).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        log::info!("Published LAN server on port {port}");
        s.flags.published.store(port, Ordering::Relaxed);
        s.flags.export_ticks.interrupt();
        s.pending = Some(Publish::Open(listener, LanSettings { port, ..settings }));
        self.apply_publish();
        Ok(port)
    }
    /// `IntegratedServer.unpublishServer`: stop listening and send every
    /// player but the owner away. False when it was not published.
    pub(super) fn unpublish(&mut self) -> bool {
        let Some(s) = self.serving.as_mut() else {
            return false;
        };
        if s.flags.published.swap(0, Ordering::Relaxed) == 0 {
            return false;
        }
        s.pending = Some(Publish::Close);
        self.apply_publish();
        true
    }
    /// IntegratedServer.tickServer: the server follows the window's render
    /// and simulation distances when they change (and Horizon's legacy combat rules).
    fn follow_distances(&mut self, flags: &Flags) {
        // IntegratedServer.getScaledTrackingDistance reads the option each time.
        self.settings.entity_distance =
            f32::from_bits(flags.entity_distance.load(Ordering::Relaxed));
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let view = flags.render_distance.load(Ordering::Relaxed).max(2);
        let old = host.hub.config.view_distance;
        if view != old {
            log::info!("Changing view distance to {view}, from {old}");
            host.hub.set_view_distance(view);
            self.settings.render_distance = view;
            self.streaming.radius = view;
            // The server's own view shrank: once it settles, give the peak's
            // memory back as the window does (`update_world`, #19332).
            if view < old {
                crate::game::world_update::set_release_pending(
                    &mut self.release_when_settled,
                    &mut self.release_last_unload,
                    true,
                );
            }
        }
        let simulation = flags.simulation_distance.load(Ordering::Relaxed).max(2);
        let old = host.hub.config.simulation_distance;
        if simulation != old {
            log::info!("Changing simulation distance to {simulation}, from {old}");
            host.hub.set_simulation_distance(simulation);
            self.settings.simulation_distance = simulation;
        }
    }

    fn apply_publish(&mut self) {
        if self.lan.is_none() {
            return;
        }
        let Some(s) = self.serving.as_mut() else {
            return;
        };
        let (Some(pending), owner) = (s.pending.take(), s.owner) else {
            return;
        };
        let allow_commands = self.allow_commands();
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let opened = match pending {
            Publish::Open(listener, settings) => {
                if let Err(e) = host.hub.lan.listen_on(listener, true) {
                    log::error!("Horizon: Open to LAN: {e}");
                }
                host.settings = settings;
                host.hub.config.force_game_mode = settings.force_game_mode;
                // IntegratedServer.setGuestCommandAccess, then updatePermissions.
                host.hub.config.guest_commands = settings.guest_commands && allow_commands;
                // The levels, the kept node answers and the node sight follow, as on any op change.
                self.resend_commands_filtered();
                true
            }
            Publish::Close => {
                host.hub.lan.stop_listening();
                log::info!(
                    "Unpublishing integrated server (was on port {})",
                    host.settings.port
                );
                let others: Vec<u32> = host
                    .hub
                    .guests
                    .iter()
                    .filter(|g| g.uuid != owner)
                    .map(|g| g.conn)
                    .collect();
                for conn in others {
                    host.hub.kick(
                        conn,
                        translatable("multiplayer.disconnect.server_shutdown", &[]),
                    );
                }
                false
            }
        };
        if opened {
            // `IntegratedServer.publishServer(scope, allowCommands, port)`:
            // `setGuestCommandAccess` updates the permissions, then the modes.
            self.update_game_mode_based_on_permission();
        }
    }
    /// The world options screen's state, read on the server.
    pub(super) fn server_options(&self) -> ServerOptions {
        let owner = self.serving.as_ref().map(|s| s.owner);
        let host = self.lan.as_ref();
        let personal_mode = host
            .and_then(|h| h.hub.guests.iter().find(|g| Some(g.uuid) == owner))
            .map_or(self.level.mode(), |g| g.game_mode);
        let published = self.published_port();
        ServerOptions {
            default_mode: self.level.mode(),
            personal_mode,
            cheats: self.allow_commands(),
            difficulty: self.ui.difficulty,
            hardcore: self.level.hardcore,
            difficulty_locked: self.level.difficulty_locked,
            port: published,
            guest_commands: published.is_some() && host.is_some_and(|h| h.settings.guest_commands),
            force: published.is_none() || host.is_some_and(|h| h.settings.force_game_mode),
        }
    }
    /// `IntegratedServer.setPersonalGameType`: the owner's game mode.
    pub(super) fn set_owner_mode(&mut self, mode: i32) {
        let Some(owner) = self.serving.as_ref().map(|s| s.owner) else {
            return;
        };
        if let Some(host) = self.lan.as_mut()
            && let Some(conn) = host
                .hub
                .guests
                .iter()
                .find(|g| g.uuid == owner)
                .map(|g| g.conn)
        {
            host.hub
                .set_game_mode(conn, mode, &self.world, Some(self.collision));
        }
    }
    /// `IntegratedServer.setWorldAllowCommands`: the owner is an operator
    /// while the world allows commands; everyone's level is sent again.
    pub(super) fn owner_allow_commands(&mut self, allow: bool) {
        let Some((owner, flags)) = self.serving.as_ref().map(|s| (s.owner, s.flags.clone())) else {
            return;
        };
        let published = self.published_port().is_some();
        if let Some(host) = self.lan.as_mut() {
            let level = if allow { 4 } else { 0 };
            host.hub.ops.insert(owner, level);
            // Splitscreen seats have the owner's permissions (`join_split`): they follow it.
            for &seat in flags.split_players.lock().unwrap().iter() {
                host.hub.ops.insert(seat, level);
            }
            if published {
                host.hub.config.guest_commands = allow && host.settings.guest_commands;
            }
            // The levels, the kept node answers and the node sight follow, as on any op change.
            self.resend_commands_filtered();
        }
    }
}

/// The server thread: a game of its own over the shared resources.
fn serve(
    res: &Arc<Resources>,
    pack: PackResources,
    options: Options,
    settings: Settings,
    launch: Launch,
    command_harness_scheduled_tick_range: bool,
    flags: Arc<Flags>,
    tasks: Receiver<Task>,
    ready: &Sender<Ready>,
) -> Result<()> {
    // The world prepares, and the registries the server sends are read, on
    // helper threads while this one builds the server's own Game: none of
    // them reads what another makes (`integrated_open` takes them up).
    let world = WorldRequest::new(
        &launch.folder,
        launch.name.as_deref(),
        launch.seed,
        launch.creative,
        launch.create.as_ref(),
        launch.rule_registry.clone(),
    )
    // `IntegratedServer.setSingleplayerProfile`: the account this world belongs to
    // (an older world's offline owner moves to it at open).
    .map(|request| {
        let request = request.owned_by(&launch.player, launch.owner);
        match &launch.safe_mode {
            Some(retry) => request.with_session_lock(retry.lock.clone()),
            None => request,
        }
    })
    .and_then(|request| {
        WorldLoader::start(
            request,
            res.clone(),
            pack.clone(),
            options.clone(),
            settings.clone(),
            flags.upgrade.clone(),
        )
    });
    let opening = Opening {
        world,
        sync: preload_sync_data(res, &pack),
    };
    let mut server = match startup::time("server.game_new", || {
        server_game(res, pack, options, settings)
    }) {
        Ok(server) => server,
        Err(e) => {
            // The world's session lock is let go before the failure is told.
            if let Ok(world) = opening.world {
                drop(world.finish());
            }
            return Err(e);
        }
    };
    // The command-parity radius is set on the window Game before integrated startup, but the
    // server has its own Game on this thread. Carry the test-only scheduled-tick bound across.
    server.command_harness_scheduled_tick_range = command_harness_scheduled_tick_range;
    server.run_integrated(launch, flags, tasks, ready, opening)
}

/// What `serve` starts beside the server's own Game.
struct Opening {
    world: Result<WorldLoader>,
    sync: Option<SyncPreload>,
}

/// Component oracles supply their own synthetic levels and entity phases.
/// They still execute on a server Game, never the client's world.
pub(super) enum ComponentHarness {
    Dispenser(String),
    Sculk(String),
    /// The hot-path benchmark (`hot_paths`), which builds its own levels the same way.
    HotPaths(String),
}

impl Game<'_> {
    pub(super) fn run_component_harness(&self, fixture: ComponentHarness) -> Result<()> {
        let (res, pack, settings) = (self.res.clone(), self.pack.clone(), self.settings.clone());
        let mut options = self.options.clone();
        options.execution_role = ExecutionRole::IntegratedServer;
        options.dedicated = Some(Vec::new());
        let result = std::thread::Builder::new()
            .name(horizon_client::crash::INTEGRATED_SERVER_THREAD.into())
            .stack_size(server_thread_stack())
            .spawn(move || {
                let run = || -> Result<()> {
                    let mut server = server_game(&res, pack, options, settings)?;
                    // The oracle supplies an already-open synthetic world rather
                    // than running the normal config and startup lifecycle.
                    server
                        .mod_phase
                        .advance(mod_api::__private::ModPhase::Config)?;
                    server
                        .mod_phase
                        .advance(mod_api::__private::ModPhase::World)?;
                    match fixture {
                        ComponentHarness::Dispenser(spec) => server.dispense_fixture(&spec),
                        ComponentHarness::Sculk(spec) => server.sculk_fixture(&spec),
                        ComponentHarness::HotPaths(output) => server.hot_paths(&output),
                    }
                };
                run().map_err(|e| e.to_string())
            })?
            .join()
            .map_err(|_| "the component harness server panicked")?;
        result.map_err(Into::into)
    }
}

pub(super) fn server_game(
    res: &Arc<Resources>,
    pack: PackResources,
    options: Options,
    settings: Settings,
) -> Result<Game<'_>> {
    let gui = UiResources::server(&pack.source)?;
    let audio = Audio::silent(&pack.source);
    Game::new(res, pack, gui, options, settings, audio, None)
}

/// Who the integrated server turns away: anyone but the owner until it is opened to the LAN.
/// The owner and splitscreen seats are let in only through memory: their window never joins over
/// the network. A host without a Microsoft account opens the world in offline mode, where a
/// player's UUID comes from their name alone, so a LAN or friends player naming themselves after
/// the host would otherwise get the host's UUID, kick the host and take their operator rights and
/// player data (vanilla always authenticates LAN guests, so there it can't happen).
fn refused(owner: bool, published: bool, split_seat: bool, memory: bool) -> bool {
    if owner || split_seat {
        !memory
    } else {
        !published
    }
}

impl Game<'_> {
    /// The server thread has already delivered its report: written to disk, or printed
    /// when it couldn't be written. The flag is set either way, since a dead server must
    /// not keep the game open. Join through the normal halt path, so a tick-loop crash
    /// finishes the server's own stop and save first, then exit without returning an
    /// error that would create another report. A panic inside a posted task happens
    /// outside the tick loop's catch, so the join doesn't promise a save there.
    pub(super) fn exit_after_server_crash(&mut self) {
        // Only the owner ends the process, as in `idle`: a splitscreen guest owns no
        // server, and exiting from its pass would skip the owner's halt.
        if self.options.split_guest || !horizon_client::crash::server_crashed() {
            return;
        }
        if self.pending_mod_export() {
            self.abort_export(Some("the integrated server crashed during export".into()));
            if self.pending_mod_export() {
                return;
            }
        }
        // A crash while the world is still loading leaves the server in `integrated_starting`.
        let starting = self
            .integrated_starting
            .take()
            .map(|starting| starting.handle);
        for mut server in self.integrated.take().into_iter().chain(starting) {
            if let Err(error) = server.halt() {
                log::error!("Horizon: crashed integrated server: {error}");
            }
        }
        std::process::exit(101);
    }
}

#[cfg(test)]
impl Game<'_> {
    /// Shares a debug request's flags with a region game for a tick test, without the window handle.
    pub(in crate::game) fn share_debug_request_for_test(&mut self, feet: [i32; 3], load_map: bool) {
        let flags = Arc::new(Flags::default());
        flags.request_debug(Some((self.dim, feet)), load_map);
        self.serving_flags = Some(flags);
    }

    /// Changes the shared debug request as the window would when its camera moves.
    pub(in crate::game) fn change_shared_debug_request_for_test(
        &mut self,
        feet: Option<[i32; 3]>,
        load_map: bool,
    ) {
        if let Some(flags) = &self.serving_flags {
            flags.request_debug(feet.map(|feet| (self.dim, feet)), load_map);
        }
    }

    /// Shares another game's debug flags, as a worker region inherited them from the server.
    pub(in crate::game) fn copy_shared_debug_flags_for_test(&mut self, other: &Game<'_>) {
        self.serving_flags = other
            .serving_flags
            .clone()
            .or_else(|| other.serving.as_ref().map(Serving::debug_flags));
    }

    /// Runs the debug publication of this game's dimension outside its tick.
    pub(in crate::game) fn publish_server_debug_for_test(&self) {
        self.publish_server_debug(self.dim);
    }

    /// Whether the shared flags received server heightmaps from a tick.
    pub(in crate::game) fn shared_debug_has_heights_for_test(&self) -> bool {
        self.serving_flags
            .as_ref()
            .is_some_and(|flags| flags.debug.lock().is_ok_and(|d| d.heights.is_some()))
    }
}

#[cfg(test)]
fn test_server(
    tasks: Sender<Task>,
    flags: Arc<Flags>,
    thread: Option<JoinHandle<()>>,
) -> Integrated {
    Integrated {
        flags,
        thread,
        emergency_save: None,
        tasks,
        world_name: String::new(),
        save_folder: String::new(),
        rule_registry: Arc::new(horizon_client::gamerules::RuleRegistry::vanilla()),
    }
}

/// A window's handle on a server that is `game` itself, with no thread: for a
/// test of what the server publishes to its window.
#[cfg(test)]
pub(super) fn serve_in_place(game: &mut Game<'_>) -> Integrated {
    let flags = Arc::new(Flags::default());
    let (tasks, receiver) = channel::<Task>();
    game.serving = Some(Serving {
        flags: flags.clone(),
        tasks: receiver,
        owner: 0,
        pending: None,
        load: LoadPhase::default(),
    });
    test_server(tasks, flags, None)
}

#[cfg(test)]
#[path = "integrated/default_gamemode_tests.rs"]
mod default_gamemode_tests;

#[cfg(test)]
pub(super) fn with_export_clock(test: impl FnOnce(&Integrated)) {
    export_clock::tests::with_clock(|server, _| test(server));
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use mod_api::prelude::*;

    #[test]
    fn a_late_lod_source_is_used_without_queuing_another_lookup() {
        struct Source;
        impl horizon_client::streaming::LodSource for Source {
            fn sampler(self: Arc<Self>) -> Box<dyn horizon_client::streaming::LodSampler> {
                unreachable!()
            }
        }
        let mut pending = None;
        let now = Instant::now();
        let later = now + CALL_TIMEOUT + Duration::from_secs(1);
        let mut reply = None;
        let dim = Dim::Overworld;
        assert!(LodRequest::poll(&mut pending, dim, now, |tx| reply = Some(tx)).is_none());
        assert!(
            LodRequest::poll(&mut pending, dim, later, |_| panic!("duplicate lookup")).is_none()
        );
        let source: FarSource = Arc::new(Source);
        reply.unwrap().send(Some(source.clone())).unwrap();
        let received =
            LodRequest::poll(&mut pending, dim, later, |_| panic!("lost reply")).unwrap();
        assert!(Arc::ptr_eq(&received, &source));
        assert!(pending.is_none());
    }

    #[test]
    #[ignore = "daily"]
    fn a_split_guest_cannot_drain_edits_while_the_owner_waits_for_its_lod_source() {
        use horizon_client::{chunk::Chunk, lan::handoff};
        use horizon_core::LevelName;

        super::super::native_entity_refs::tests::with_client_game(|guest| {
            let _pipe = super::super::native_client_session::tests::logged_client(guest);
            guest.options.split_guest = true;
            let dim = Dim::Overworld;
            let mut pending = None;
            let mut reply = None;
            let now = Instant::now();
            assert!(LodRequest::poll(&mut pending, dim, now, |tx| reply = Some(tx)).is_none());
            let edit = Arc::new(Chunk::empty(31, 19));
            handoff::changed(LevelName::OVERWORLD, &edit);
            guest.update_world();
            assert!(guest.remote.is_some());
            reply
                .unwrap()
                .send(Some(guest.streaming.lod_source()))
                .unwrap();
            assert!(LodRequest::poll(&mut pending, dim, now, |_| panic!("lost reply")).is_some());
            let edits = handoff::take_changed(dim.id());
            assert!(edits.iter().any(|chunk| Arc::ptr_eq(chunk, &edit)));
        });
    }

    #[test]
    fn a_missing_lod_level_is_retried_and_old_replies_are_retired() {
        let mut pending = None;
        let now = Instant::now();
        let dim = Dim::Overworld;
        assert!(LodRequest::poll(&mut pending, dim, now, |tx| tx.send(None).unwrap()).is_none());
        assert!(LodRequest::poll(&mut pending, dim, now, |_| panic!("immediate retry")).is_none());
        let later = now + Duration::from_secs(1);
        let mut old = None;
        assert!(LodRequest::poll(&mut pending, dim, later, |tx| old = Some(tx)).is_none());
        let mut end = None;
        assert!(LodRequest::poll(&mut pending, Dim::End, later, |tx| end = Some(tx)).is_none());
        assert!(old.unwrap().send(None).is_err());
        drop(pending);
        assert!(end.unwrap().send(None).is_err());
    }

    fn jail() -> mod_api::PermissionNode {
        mod_api::PermissionNode::new("test.jail", mod_api::PermissionValueType::Boolean)
    }

    /// `jail <who:word>` asks `test.jail`, granted from admins.
    struct Gated;

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Gated {
        fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
            event
                .nodes
                .add(
                    jail(),
                    mod_api::NodeDefault::Level(mod_api::PermissionLevel::Admins),
                )
                .unwrap();
        }

        fn register_node_commands(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::RegisterNodeCommandsEvent<'_>,
        ) {
            event
                .commands
                .push(mod_api::Command::new("jail <who:word>").with_node(&jail()));
        }
    }

    /// Whether the last command tree `rx` was sent offers the literal `jail`; None if none was.
    fn last_tree_offers_jail(
        rx: &std::sync::mpsc::Receiver<horizon_client::lan::Out>,
    ) -> Option<bool> {
        let mut offers = None;
        for sent in rx.try_iter() {
            let bodies = match sent {
                horizon_client::lan::Out::Packet(body) => vec![body.to_vec()],
                horizon_client::lan::Out::Packets(bodies) => {
                    bodies.iter().map(|b| b.to_vec()).collect()
                }
                horizon_client::lan::Out::Disconnect(_) => Vec::new(),
            };
            for body in bodies {
                let mut r = horizon_protocol::buf::Reader::new(&body);
                if r.varint().ok() == Some(horizon_protocol::ids::play::clientbound::COMMANDS) {
                    offers = Some(body.windows(5).any(|w| w == b"\x04jail"));
                }
            }
        }
        offers
    }

    /// A world server that refuses to start leaves the game on the title's error screen with the
    /// reason; without a title, or in a harness's `--world` run, the error ends it.
    #[test]
    #[ignore = "daily"]
    fn a_world_that_fails_to_open_returns_to_the_title() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let root = tempfile::tempdir().unwrap();
            let fail = |game: &mut crate::game::Game<'_>| {
                let (ready_tx, ready) = channel();
                let (tasks, _tasks) = channel();
                ready_tx
                    .send(Err(OpenFailure::Other("its high blocks would go".into())))
                    .unwrap();
                game.integrated_starting = Some(Starting {
                    handle: Integrated {
                        emergency_save: None,
                        flags: Arc::new(Flags::default()),
                        thread: None,
                        tasks,
                        world_name: String::new(),
                        save_folder: "World".into(),
                        rule_registry: Arc::new(crate::game::api_values::game_rule_registry()),
                    },
                    ready,
                    player: "Player".into(),
                    folder: "World".into(),
                    new_world: false,
                    safe_mode: false,
                    offers_safe_mode: false,
                });
                game.poll_integrated_start()
            };
            game.title = None;
            assert!(fail(game).is_err());
            game.title = Some(horizon_client::title::Title::new(
                root.path().join("saves"),
                root.path(),
                "",
            ));
            game.options.world = Some("World".into());
            game.options.headless = true;
            assert!(fail(game).is_err(), "a harness's --world run ends");
            game.options.world = None;
            fail(game).unwrap();
            assert!(game.integrated_starting.is_none());
            let horizon_client::title::Mode::Error {
                message, return_to, ..
            } = &game.title.as_ref().unwrap().mode
            else {
                panic!("the title does not show the error");
            };
            assert_eq!(message, "its high blocks would go");
            assert!(matches!(**return_to, horizon_client::title::Mode::Main));
        });
    }

    /// `setWorldAllowCommands` sends the owner a tree its new level decides: a path a node grants
    /// from admins is offered once commands are allowed and left out again once they are not.
    #[test]
    #[ignore = "daily"]
    fn allowing_commands_sends_the_owner_the_paths_its_new_level_grants() {
        let mods = vec![mod_api::ModEntry::new("gated", Box::new(Gated))];
        mod_platform::testing::with_mods(mods.into(), || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                game.build_registries();
                game.gather_permission_nodes("");
                game.register_native_commands();
                let (_tasks, receiver) = channel::<Task>();
                game.serving = Some(Serving {
                    flags: Arc::new(Flags::default()),
                    tasks: receiver,
                    owner: 13,
                    pending: None,
                    load: LoadPhase::default(),
                });
                let (tx, rx) = std::sync::mpsc::channel();
                let host = game.lan.as_mut().unwrap();
                let i = host.hub.guests.iter().position(|g| g.conn == 13).unwrap();
                host.hub.guests.update(i, |g| {
                    g.sender = horizon_client::lan::PlayerSender::new(tx, Arc::default())
                });
                game.owner_allow_commands(true);
                assert_eq!(last_tree_offers_jail(&rx), Some(true), "commands allowed");
                game.owner_allow_commands(false);
                assert_eq!(last_tree_offers_jail(&rx), Some(false), "commands off");
            })
        });
    }

    /// RD-0037: lowering the window's view distance in an integrated server
    /// shrinks the server's streaming radius at once, and the per-tick
    /// streaming update keeps it there (raising it again restores it).
    #[test]
    #[ignore = "daily"]
    fn integrated_server_streaming_radius_follows_the_windows_view_distance() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let flags = Flags::default();
            for radius in [32, 8, 16] {
                flags.render_distance.store(radius, Ordering::Relaxed);
                game.follow_distances(&flags);
                assert_eq!(game.streaming.radius, radius, "follow_distances {radius}");
                game.update_dedicated_streaming();
                assert_eq!(game.streaming.radius, radius, "tick update {radius}");
                assert_eq!(game.settings.render_distance, radius);
            }
        });
    }

    fn see() -> mod_api::PermissionNode {
        mod_api::PermissionNode::new("test.see", mod_api::PermissionValueType::Boolean)
    }

    /// Declares `test.see`, granted from admins.
    struct Sight;

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Sight {
        fn permission_gather_nodes(&self, event: &mut mod_api::PermissionGatherNodesEvent<'_>) {
            event
                .nodes
                .add(
                    see(),
                    mod_api::NodeDefault::Level(mod_api::PermissionLevel::Admins),
                )
                .unwrap();
        }
    }

    /// `setWorldAllowCommands` reaches node sight: the owner made an operator sees a player
    /// hidden by an admins' node, and loses sight of them when commands are turned off again.
    #[test]
    #[ignore = "daily"]
    fn allowing_commands_refreshes_who_sees_a_node_hidden_player() {
        let mods = vec![mod_api::ModEntry::new("sight", Box::new(Sight))];
        mod_platform::testing::with_mods(mods.into(), || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                game.gather_permission_nodes("");
                let (_tasks, receiver) = channel::<Task>();
                game.serving = Some(Serving {
                    flags: Arc::new(Flags::default()),
                    tasks: receiver,
                    owner: 13,
                    pending: None,
                    load: LoadPhase::default(),
                });
                let hidden = game.player(12).unwrap();
                assert!(game.player_hide_node(hidden, Some(&see())));
                let sees = |game: &crate::game::Game<'_>| {
                    game.lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(13)
                        .unwrap()
                        .tracker
                        .sees_hidden(12)
                };
                game.owner_allow_commands(true);
                assert!(sees(game), "granted with the owner's new level");
                game.owner_allow_commands(false);
                assert!(!sees(game), "revoked with it");
            })
        });
    }

    #[test]
    fn failed_server_ticks_record_the_reason_and_request_shutdown() {
        let tick_cases: [(fn() -> Result<()>, &str); 2] = [
            (|| Err("export tick error".into()), "export tick error"),
            (
                || panic!("export tick panic"),
                "the server thread panicked: export tick panic",
            ),
        ];
        for (tick, expected) in tick_cases {
            let flags = Flags::default();
            assert_eq!(flags.run_tick(tick).unwrap_err(), expected);
            assert!(flags.stop.load(Ordering::Acquire));
            assert_eq!(flags.failure.lock().unwrap().as_deref(), Some(expected));
        }
    }

    #[test]
    #[ignore = "daily"]
    fn posted_native_panic_writes_one_server_report() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().to_path_buf();
        let previous = std::panic::take_hook();
        horizon_client::crash::install(home.clone(), "client");
        let (tasks, receiver) = channel::<Task>();
        let mut server = test_server(tasks, Arc::new(Flags::default()), None);
        assert!(server.post(|_| {
            let _guard = horizon_client::crash::enter_native_mod(horizon_client::crash::ModCall {
                id: "example:posted",
                hook: "server_tick",
                part: None,
            });
            panic!("posted integrated panic 3494");
        }));
        server.thread = Some(
            std::thread::Builder::new()
                .name(horizon_client::crash::INTEGRATED_SERVER_THREAD.into())
                .stack_size(server_thread_stack())
                .spawn(move || {
                    crate::game::native_entity_refs::tests::with_game(|game| {
                        receiver.recv().unwrap()(game);
                    });
                })
                .unwrap(),
        );
        assert_eq!(
            server.halt().unwrap_err().to_string(),
            "the integrated server panicked"
        );
        std::panic::set_hook(previous);
        let reports: Vec<_> = std::fs::read_dir(home.join("crash-reports"))
            .unwrap()
            .map(|p| p.unwrap().path())
            .collect();
        assert_eq!(reports.len(), 1);
        // `MinecraftServer.runServer` saves a server report even under a client install.
        let file = reports[0].file_name().unwrap().to_string_lossy();
        assert!(file.ends_with("-server.txt"), "{file}");
        let text = std::fs::read_to_string(&reports[0]).unwrap();
        assert!(text.contains("Description: Exception in server tick loop"));
        assert!(text.contains("Server thread"));
        assert!(text.contains("posted integrated panic 3494"));
        assert!(text.contains("in native mod example:posted, hook server_tick"));
    }

    /// The server thread keeps guest headroom, and a larger `RUST_MIN_STACK` still
    /// reaches it (arismoko/horizon#2430).
    #[test]
    fn the_server_thread_stack_keeps_guest_headroom_and_larger_overrides() {
        let minimum = 136 * 1024 * 1024;
        assert_eq!(super::stack_for(None), minimum);
        assert_eq!(
            super::stack_for(Some("1048576")),
            minimum,
            "smaller asks keep guest headroom"
        );
        assert_eq!(super::stack_for(Some("268435456")), 256 * 1024 * 1024);
        assert_eq!(super::stack_for(Some("16777216")), minimum);
        assert_eq!(
            super::stack_for(Some("lots")),
            minimum,
            "an unparsed value is ignored"
        );
    }

    /// Observe both teardownPublishedState and the dropped server task queue.
    pub(in crate::game) fn install_serving(
        game: &mut Game<'_>,
        published: bool,
    ) -> impl Fn() -> bool + Send + Sync + 'static {
        let flags = Arc::new(Flags::default());
        flags
            .published
            .store(u16::from(published), Ordering::Relaxed);
        let (tasks, receiver) = channel();
        game.serving = Some(Serving {
            flags: flags.clone(),
            tasks: receiver,
            owner: 0,
            pending: None,
            load: LoadPhase::default(),
        });
        move || {
            flags.published.load(Ordering::Relaxed) == 0 && tasks.send(Box::new(|_| {})).is_err()
        }
    }

    #[test]
    #[ignore = "daily"]
    fn integrated_rules_screen_shares_server_session_registry() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let registry = Arc::new(horizon_client::gamerules::RuleRegistry::with_categories(&[
                "example:machines".into(),
            ]));
            let request =
                WorldRequest::new("test", None, None, true, None, registry.clone()).unwrap();
            let (tasks, _receiver) = channel();
            game.integrated = Some(Integrated {
                emergency_save: None,
                flags: Arc::new(Flags::default()),
                thread: None,
                tasks,
                world_name: "test".into(),
                save_folder: "test".into(),
                rule_registry: registry.clone(),
            });
            assert!(Arc::ptr_eq(
                &request.rule_registry,
                &game.integrated.as_ref().unwrap().rule_registry
            ));
            assert!(game.test_open_remote_rules(Vec::new()));
            assert!(
                request
                    .rule_registry
                    .categories()
                    .contains(&"example:machines".to_owned())
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn client_session_identifies_only_its_own_integrated_server() {
        super::super::native_entity_refs::tests::with_client_game(|game| {
            let _pipe = super::super::native_client_session::tests::logged_client(game);
            let (tasks, _waiting_server) = channel();
            game.integrated = Some(Integrated {
                emergency_save: None,
                flags: Arc::new(Flags::default()),
                thread: None,
                tasks,
                world_name: "First world".into(),
                save_folder: "first_world".into(),
                rule_registry: Arc::new(horizon_client::gamerules::RuleRegistry::vanilla()),
            });
            let local = game.client_session().client_server().unwrap();
            assert!(local.integrated_local);
            assert_eq!(local.name.as_deref(), Some("First world"));
            assert_eq!(local.address, None);
            assert_eq!(local.save_folder.as_deref(), Some("first_world"));
            game.integrated.as_mut().unwrap().world_name = "Renamed world".into();
            assert_eq!(
                game.client_session()
                    .client_server()
                    .unwrap()
                    .name
                    .as_deref(),
                Some("Renamed world")
            );
            let renamed = game.client_session().client_server().unwrap();
            assert_eq!(renamed.save_folder, local.save_folder);
            game.integrated.take();
            let guest = game.client_session().client_server().unwrap();
            assert!(!guest.integrated_local);
            assert_eq!(guest.name, None);
            assert_eq!(guest.save_folder, None);
            assert_eq!(guest.address, None);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn integrated_tick_panic_saves_changed_world() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let root = std::env::temp_dir().join(format!(
                "horizon-integrated-crash-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&root).unwrap();
            game.world_root = root.clone();
            game.save = Arc::new(horizon_client::save::SaveDir::new(
                root.clone(),
                horizon_client::save::LevelShape::OVERWORLD,
            ));
            // Crash shutdown only saves an adopted world whose storage is owned.
            game.session_lock = Some(horizon_client::save::SessionLock::acquire(&root).unwrap());
            game.world_adopted = true;
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(
                    game.motion,
                    horizon_core::geometry::Vec3::new(8.5, 64.0, 8.5),
                )
                .unwrap(),
            );
            let flags = Arc::new(Flags::default());
            flags.fail_tick.store(true, Ordering::Relaxed);
            flags.published.store(1234, Ordering::Relaxed);
            let (_sender, tasks) = channel();
            game.serving = Some(Serving {
                flags: flags.clone(),
                tasks,
                owner: 1,
                pending: None,
                load: LoadPhase::default(),
            });
            let error = game.integrated_tick_loop(&flags).unwrap_err();
            assert_eq!(
                error.to_string(),
                "the server thread panicked: integrated tick fixture"
            );
            let saved = horizon_client::save::Level::read(&root).unwrap();
            // The world's own data; the players are the hub's guests, and this world has none.
            assert_eq!(saved.name, "saved after integrated tick panic");
            assert_eq!(flags.published.load(Ordering::Relaxed), 0);
            assert!(game.session_lock.is_none());
            std::fs::remove_dir_all(&root).ok();
        });
    }

    /// A spawn area that never loads (this fixture streams no terrain) holds the open until the
    /// player quits or a crash asks for the last save; either ends the wait.
    #[test]
    #[ignore = "daily"]
    fn a_stop_ends_the_wait_for_the_spawn_area() {
        type Stop = fn(&Flags);
        let stops: [(&str, Stop); 2] = [
            ("the player quits", Flags::request_stop),
            ("a worker crashes", |flags| {
                let server = std::thread::spawn(|| {});
                let id = server.thread().id();
                server.join().unwrap();
                flags.emergency_save(id, Duration::ZERO);
            }),
        ];
        crate::game::native_entity_refs::tests::with_game(|game| {
            for (why, stop) in stops {
                let flags = Arc::new(Flags::default());
                let (_sender, tasks) = channel();
                game.serving = Some(Serving {
                    flags: flags.clone(),
                    tasks,
                    owner: 1,
                    pending: None,
                    load: LoadPhase::default(),
                });
                game.player = None;
                let asked = std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(300));
                    let asked = Instant::now();
                    stop(&flags);
                    asked
                });
                game.settle_spawn().unwrap();
                let returned = Instant::now();
                let asked = asked.join().unwrap();
                assert!(returned >= asked, "{why}: the wait ended on its own");
                assert!(returned - asked < Duration::from_secs(5), "{why}");
                game.serving = None;
            }
        });
    }

    /// A server's run whose first integrated tick panics: the tick loop's own crash stop, then
    /// the lifecycle's. Returns the run's result.
    pub(in crate::game) fn run_a_failing_integrated_tick(
        game: &mut crate::game::Game<'_>,
    ) -> horizon_client::Result<()> {
        let flags = Arc::new(Flags::default());
        flags.fail_tick.store(true, Ordering::Relaxed);
        let (_sender, tasks) = channel();
        game.serving = Some(Serving {
            flags: flags.clone(),
            tasks,
            owner: 1,
            pending: None,
            load: LoadPhase::default(),
        });
        game.run_server_lifecycle(false, |game, began| {
            *began = true;
            game.integrated_tick_loop(&flags)
        })
    }

    /// A failed tick's own crash stop can unwind, here in a config listener: the stop the
    /// lifecycle runs after it is a crash's too, which leaves the beds as they are.
    #[test]
    #[ignore = "daily"]
    fn an_unwound_crash_stop_is_finished_as_a_crash() {
        struct ConfigPanic;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for ConfigPanic {
            fn register_configs(
                &self,
                _: mod_api::HostSide,
                e: &mut mod_api::RegisterConfigsEvent<'_>,
            ) {
                e.configs.push(mod_api::Config::new(
                    "crash",
                    mod_api::ConfigKind::Server,
                    "",
                ));
            }
            fn config_unloading(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::ConfigUnloadingEvent<'_>,
            ) {
                panic!("config unloading listener");
            }
        }
        let mods = vec![mod_api::ModEntry::new("crash", Box::new(ConfigPanic))];
        mod_platform::testing::with_mods(mods.into(), || {
            crate::game::native_entity_refs::tests::with_game(|game| {
                let root = tempfile::tempdir().unwrap();
                game.world_root = root.path().to_path_buf();
                game.save = Arc::new(horizon_client::save::SaveDir::new(
                    root.path().to_path_buf(),
                    horizon_client::save::LevelShape::OVERWORLD,
                ));
                game.session_lock =
                    Some(horizon_client::save::SessionLock::acquire(root.path()).unwrap());
                game.world_adopted = true;
                game.native_configs_server_start(root.path(), false);
                game.player_beds.push((Dim::Overworld, [0, 64, 0]));
                let flags = Arc::new(Flags::default());
                flags.fail_tick.store(true, Ordering::Relaxed);
                let (_sender, tasks) = channel();
                game.serving = Some(Serving {
                    flags: flags.clone(),
                    tasks,
                    owner: 1,
                    pending: None,
                    load: LoadPhase::default(),
                });
                let result = game.run_server_lifecycle(false, |game, began| {
                    *began = true;
                    game.integrated_tick_loop(&flags)
                });
                assert!(result.is_err());
                assert!(!game.world_adopted, "the stop finished");
                assert_eq!(game.player_beds.len(), 1, "a crash's stop leaves the beds");
            });
        });
    }

    #[test]
    fn emergency_save_waits_for_finished_and_times_out() {
        let flags = Arc::new(Flags::default());
        let saving = flags.clone();
        let server = std::thread::spawn(move || {
            let _finished = Finished(saving.clone());
            while !saving.stop.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
        });
        let id = server.thread().id();
        assert!(flags.emergency_save(id, Duration::from_secs(2)));
        assert!(flags.finished.load(Ordering::Acquire));
        server.join().unwrap();
        assert!(flags.emergency_save(id, Duration::ZERO));
        let flags = Flags::default();
        let started = Instant::now();
        assert!(!flags.emergency_save(id, Duration::from_millis(20)));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(flags.stop.load(Ordering::Relaxed));
        let flags = Flags::default();
        assert!(flags.emergency_save(std::thread::current().id(), Duration::ZERO));
        assert!(!flags.stop.load(Ordering::Relaxed));
    }

    #[test]
    fn pregen_toggle_back_is_queued_while_server_is_busy() {
        let (tasks, waiting_server) = channel();
        let server = test_server(tasks, Arc::new(Flags::default()), None);
        // The receiver deliberately does not run either task between the updates. In particular,
        // the dispatcher can still show the old value when the owner toggles back.
        server.queue_pregen_option(true);
        server.queue_pregen_option(false);
        assert!(
            waiting_server.try_recv().is_ok(),
            "enable must reach the server"
        );
        assert!(waiting_server.try_recv().is_ok(), "disable must follow it");
        assert!(waiting_server.try_recv().is_err());
    }

    #[test]
    fn the_owner_and_splitscreen_seats_are_let_in_only_through_memory() {
        // (owner, published, seat, memory)
        assert!(!refused(false, false, true, true), "a local seat joins");
        assert!(
            refused(false, true, true, false),
            "a LAN player under a seat's name"
        );
        assert!(refused(false, false, true, false));
        assert!(
            !refused(false, true, false, false),
            "anyone once open to the LAN"
        );
        assert!(refused(false, false, false, false), "nobody else before");
        assert!(!refused(true, false, false, true), "the owner");
        assert!(
            !refused(true, true, false, true),
            "the owner once open to the LAN"
        );
        assert!(
            refused(true, true, false, false),
            "a LAN player under the owner's offline name"
        );
        assert!(refused(true, false, false, false));
    }

    #[test]
    fn shutdown_request_does_not_join_a_server_still_saving() {
        let flags = Arc::new(Flags::default());
        let (release, wait) = channel();
        let (tasks, _) = channel();
        let server = test_server(
            tasks,
            flags.clone(),
            Some(std::thread::spawn(move || wait.recv().unwrap())),
        );
        server.request_stop();
        assert!(flags.stop.load(Ordering::Relaxed));
        assert!(!server.stopped());
        release.send(()).unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn shutdown_reports_a_failed_server_save() {
        let flags = Arc::new(Flags::default());
        let saving = flags.clone();
        let (tasks, _) = channel();
        let server = test_server(
            tasks,
            flags,
            Some(std::thread::spawn(move || {
                *saving.failure.lock().unwrap() = Some("disk write failed".into());
            })),
        );
        assert_eq!(server.stop().unwrap_err().to_string(), "disk write failed");
    }
}
