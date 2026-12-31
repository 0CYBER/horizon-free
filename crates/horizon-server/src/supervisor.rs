//! `horizon-server run`: writes `server.properties` from `server.toml`, runs the engine with the console on
//! stdin, serves the control API, stops the game cleanly on Ctrl-C, SIGTERM or `stop`, and restarts it when
//! it crashes (docs/server.md, sections 2 and 7). An update restarts the game on another release and goes
//! back by itself when the new game doesn't come up.

use crate::{
    api::{self, Phase, Shared},
    backup, engine, hooks, prune, signals,
    update::{self, UpdateInstall},
};
use horizon_server_launch::{
    self as launch,
    config::{self, Config},
};
use serde_json::json;
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ExitStatus},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// After this many crashes within [`CRASH_WINDOW`] the supervisor stops restarting the game.
const MAX_CRASHES: usize = 5;
const CRASH_WINDOW: Duration = Duration::from_secs(600);
/// The first wait before a restart; it doubles after each crash, up to [`MAX_BACKOFF`].
const FIRST_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(300);
/// How long `stop` may take before the game is killed.
const STOP_TIMEOUT: Duration = Duration::from_secs(120);
/// How often the post-`Done` readiness probe retries while the game finishes its initial save and
/// hands its control endpoint from the startup stub to the tick loop. Short, so `Running` (and with
/// it `notification/server/started`) follows the game's first real answer within milliseconds.
const READY_PROBE_INTERVAL: Duration = Duration::from_millis(15);
/// How long the supervise loop waits between looks when nothing wakes it ([`Shared::wake`]).
const SUPERVISE_INTERVAL: Duration = Duration::from_millis(50);

/// A line from the supervisor, in the game's log format (`[HH:mm:ss] [thread/LEVEL]: message`, local time
/// as the game's own lines), on stdout and in the log the API serves.
pub fn note(shared: &Shared, level: &str, message: &str) {
    let line = format!(
        "[{}] [Supervisor/{level}]: {message}",
        chrono::Local::now().format("%H:%M:%S")
    );
    println!("{line}");
    shared.log_line(line);
}

#[derive(Debug)]
pub enum LockError {
    Held {
        dir: PathBuf,
    },
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Held { dir } => write!(f, "a server is already running in {}", dir.display()),
            Self::Io { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for LockError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Held { .. } => None,
            Self::Io { source, .. } => Some(source),
        }
    }
}

/// The folder's lock: one supervisor per server folder. Released when the process ends, even by a crash.
pub fn lock(dir: &Path) -> Result<File, LockError> {
    let state = dir.join(".horizon");
    if let Err(source) = std::fs::create_dir_all(&state) {
        return Err(LockError::Io {
            path: state,
            source,
        });
    }
    let path = state.join("lock");
    let file = match File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
    {
        Ok(file) => file,
        Err(source) => return Err(LockError::Io { path, source }),
    };
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(LockError::Held { dir: dir.into() }),
        Err(std::fs::TryLockError::Error(source)) => Err(LockError::Io { path, source }),
    }
}

/// Only contention means there is a supervisor to contact or wait for.
pub fn lock_if_idle(dir: &Path) -> Result<Option<File>, String> {
    match lock(dir) {
        Ok(file) => Ok(Some(file)),
        Err(LockError::Held { .. }) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// [`lock`] for work on the world: a restore that a crash cut short is undone first.
pub fn lock_world(dir: &Path) -> Result<File, String> {
    let lock = lock(dir).map_err(|e| e.to_string())?;
    if let Some(done) = backup::recover(dir)? {
        eprintln!("horizon-server: {done}");
    }
    Ok(lock)
}

/// `attempt` (one that takes the folder's lock) retried for up to a second. A process another test
/// spawns holds a copy of the lock's descriptor between its fork and exec: the lock comes back once that
/// child has exec'd.
#[cfg(test)]
pub(crate) fn retried<T, E>(mut attempt: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    let mut result = attempt();
    for _ in 0..50 {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        result = attempt();
    }
    result
}

/// `[prune_chunks]` (prune.rs): a dry run in the background while the game starts, a delete before it
/// starts. `mode` goes back to "off" first, so a crash halfway never repeats it unasked.
fn prune_chunks(shared: &Arc<Shared>, dir: &Path, config: &Config) -> Result<(), String> {
    use crate::prune;
    let settings = config.prune_chunks.clone();
    if let Err(e) = config::update(
        dir,
        "prune_chunks",
        "mode",
        toml::Value::String("off".into()),
    ) {
        note(
            shared,
            "WARN",
            &format!(
                "Chunk prune not run: server.toml's prune_chunks.mode can't be set back to \"off\" ({e})"
            ),
        );
        return Ok(());
    }
    let world = dir.join(&config.world.name);
    let threads = thread::available_parallelism().map_or(2, |n| n.get());
    let finish = |shared: &Shared, dir: &Path, result: Result<prune::Outcome, String>| match result
    {
        Ok(outcome) => {
            let at = match prune::write_report(dir, &outcome) {
                Ok(path) => path.display().to_string(),
                Err(e) => format!("not written: {e}"),
            };
            note(
                shared,
                "INFO",
                &format!("Chunk prune: {} (report: {at})", outcome.summary),
            );
        }
        Err(e) => note(
            shared,
            "ERROR",
            &format!("Chunk prune failed; some files may already have been changed: {e}"),
        ),
    };
    if settings.mode == horizon_server_launch::prune::Mode::Delete {
        note(
            shared,
            "INFO",
            "Chunk prune: deleting barely visited chunks before the game starts (server.toml [prune_chunks])",
        );
        let result = prune::run(&world, &settings, true, threads);
        let failure = result.as_ref().err().cloned();
        finish(shared, dir, result);
        if let Some(e) = failure {
            return Err(e);
        }
    } else if horizon_platform::world::world_storage::is_native(&world) {
        note(
            shared,
            "INFO",
            "Chunk prune: dry run before the game starts, nothing is deleted (server.toml [prune_chunks])",
        );
        let result = prune::run(&world, &settings, false, threads);
        finish(shared, dir, result);
    } else {
        note(
            shared,
            "INFO",
            "Chunk prune: dry run in the background, nothing is deleted (server.toml [prune_chunks])",
        );
        let (shared, dir) = (shared.clone(), dir.to_owned());
        thread::spawn(move || {
            let result = prune::run(&world, &settings, false, (threads / 2).max(1));
            finish(&shared, &dir, result);
        });
    }
    Ok(())
}

/// Run before every engine start, not only when the one-shot prune setting is still enabled.
fn prepare_world(shared: &Arc<Shared>, dir: &Path, config: &Config) -> Result<(), String> {
    let world = dir.join(&config.world.name);
    prune::recover(&world)?;
    if config.prune_chunks.mode != horizon_server_launch::prune::Mode::Off
        && let Err(e) = prune_chunks(shared, dir, config)
    {
        // A failed region rolls itself back: with no journal left, the world is whole (the regions
        // pruned before it stay pruned) and the server starts. Only a pending recovery stops it.
        prune::recover(&world)?;
        note(
            shared,
            "WARN",
            &format!("Chunk prune failed, the server starts without the rest of it: {e}"),
        );
    }
    Ok(())
}

/// `[proxy]` on: starts its listener on the public port and says which port the game listens on, behind it.
/// With it off, a `forwarding.secret` the proxy left is removed (the game would refuse everyone else with it).
fn start_proxy(shared: &Arc<Shared>, dir: &Path, config: &Config) -> Result<Option<u16>, String> {
    // Decided here once, like the listeners: a later `server.port`/`bind` edit
    // waits for the restart that applies it, and the query keeps telling players
    // the address they really use.
    *shared.hosting.lock().unwrap() = Some(crate::api::Hosting {
        ip: config.server.bind.clone(),
        port: config.server.port,
    });
    if !config.proxy.enabled {
        crate::proxy::remove_own_secret(dir);
        return Ok(None);
    }
    let mut config = config.clone();
    if config.proxy.game_port == 0 {
        let free = std::net::TcpListener::bind(("127.0.0.1", 0))
            .map_err(|e| format!("[proxy] has no free port: {e}"))?;
        config.proxy.game_port = free.local_addr().map_err(|e| e.to_string())?.port();
    }
    let log = shared.clone();
    let proxy = crate::proxy::start(dir, &config, move |level, line| note(&log, level, line))?;
    *shared.proxy.lock().unwrap() = Some(proxy);
    note(
        shared,
        "INFO",
        &format!(
            "Proxy on port {}: the game listens on 127.0.0.1:{} behind it",
            config.server.port, config.proxy.game_port
        ),
    );
    Ok(Some(config.proxy.game_port))
}

enum Exit {
    /// Asked to stop, or the game ended by itself without an error (`stop` typed in its console, the EULA
    /// not agreed, the port taken): not restarted.
    Stopped,
    /// Asked to restart (`horizon-server restart`, `/restart`).
    Restart,
    Crashed(ExitStatus),
    /// Started on another release, the game wasn't up in time and was stopped.
    NotUp,
}

/// A game started on another release that has yet to come up: what to go back to if it doesn't.
struct Watch {
    from: String,
    to: String,
    /// The release `previous` named before the switch.
    previous: Option<String>,
    /// The backup of the world made just before the switch.
    backup: String,
    timeout: Duration,
    deadline: Instant,
    /// `updates.keep`: the other releases kept once the game is up.
    keep: u32,
}

pub fn run(dir: &Path) -> Result<(), String> {
    signals::install();
    let config = Config::load(dir)?;
    let program = launch::program(&config, dir)?;
    let resources = launch::resources(&config, dir, Some(&program))?;
    // Half-copied game files would only crash the engine again at every restart: name what is missing.
    engine::check_prepared(&resources)?;
    // A game the system can't load would only crash again at every restart: say why at once.
    engine::check_starts(&program)?;
    let _lock = lock_world(dir)?;
    let shared = Shared::new(dir);
    // This thread runs the supervise loop.
    let _ = shared.supervisor.set(thread::current());
    if config
        .properties
        .contains_key("disable_vanilla_chunk_loaders")
        && let Err(error) = config::promote_loader_toggle(dir)
    {
        note(
            &shared,
            "WARN",
            &format!("Keeping the loader property: {error}"),
        );
    }
    for old in backup::left_over(dir) {
        note(
            &shared,
            "WARN",
            &format!(
                "A replaced world is still in {}: move or delete it",
                old.display()
            ),
        );
    }
    let _endpoint = api::start(shared.clone())?;
    if let Some(address) = crate::management::start(shared.clone())? {
        note(
            &shared,
            "INFO",
            &format!("Json-RPC Management connection listening on {address}"),
        );
    }
    crate::rcon::start(shared.clone())?;
    crate::query::start(shared.clone())?;
    let _panel = match config.panel.address() {
        Ok(Some(address)) => match crate::panel::start(shared.clone(), address) {
            Ok(panel) => {
                note(
                    &shared,
                    "INFO",
                    &format!(
                        "Web panel on http://{address} (`horizon-server panel` prints a login link)"
                    ),
                );
                Some(panel)
            }
            Err(e) => {
                note(
                    &shared,
                    "WARN",
                    &format!("The web panel can't listen on {address}: {e}"),
                );
                None
            }
        },
        Ok(None) => None,
        Err(e) => {
            note(&shared, "WARN", &e);
            None
        }
    };
    sample(shared.clone());
    crate::events::poll_game(shared.clone());
    crate::discord::start(shared.clone(), config.discord.clone());
    schedule_backups(shared.clone());
    check_updates(shared.clone());
    // `[proxy]` is decided here, once: its listener lives as long as the supervisor.
    let game_port = start_proxy(&shared, dir, &config)?;
    let force_stop = Arc::new(AtomicBool::new(false));
    let console = console_lines(std::io::stdin(), shared.clone(), force_stop.clone());
    // Announce only after the control channel is ready. Hosting panels use this
    // to distinguish this protocol from older supervisors.
    println!("[horizon] force-stop-v1");
    let mut crashes: Vec<Instant> = Vec::new();
    let mut watch: Option<Watch> = None;
    let (mut program, mut resources) = (program, resources);
    loop {
        // First, so that it can prepare anything this start reads, server.toml included, and so that its
        // failure leaves a queued restore or update undone.
        if !run_before(&shared, dir, &console, &force_stop)? {
            return Ok(());
        }
        let backup_gate = shared.backing_up.lock().unwrap();
        // Read again before every start: edits to server.toml apply on the next restart, and so does a
        // switch to another release.
        let mut config = Config::load(dir)?;
        config.proxy.enabled = game_port.is_some();
        if let Some(port) = game_port {
            config.proxy.game_port = port;
        }
        // Queued while the game ran, stopped or was already stopping: applied before this start,
        // whatever ended the last game, not left for some later restart.
        if let Some(w) = apply_queued(&shared, dir, &config) {
            watch = Some(w);
        }
        // Only if a restore above failed and could not put the world back either.
        if let Err(e) = backup::recover(dir) {
            note(&shared, "ERROR", &format!("Not starting: {e}"));
            return Err(e);
        }
        if let Ok(found) = launch::program_in(&config, dir, shared.install.as_ref())
            && let Ok(found_resources) = launch::resources(&config, dir, Some(&found))
        {
            (program, resources) = (found, found_resources);
        }
        let written = config
            .write_properties(dir)
            .map_err(|e| format!("server.properties: {e}"))?;
        prepare_world(&shared, dir, &config)?;
        note(
            &shared,
            "INFO",
            &format!(
                "Starting {} with the game files in {}",
                program.display(),
                resources.display()
            ),
        );
        shared.set_phase(Phase::Starting);
        drop(backup_gate);
        if force_stop.load(Ordering::SeqCst) {
            handle_force_stop(&shared);
            return Ok(());
        }
        let transfers = config.transfer.engine_arg();
        // The claims on the folders the game leases live as long as the game: the next start takes
        // them again on the release `current` points at then.
        let spawned = engine::spawn(
            &program,
            &resources,
            dir,
            config.engine.low_memory,
            config.engine.parallel_tick,
            &config.entities,
            &config.regions,
            transfers.as_deref(),
        );
        let (mut child, _leases) = match spawned {
            Ok(spawned) => spawned,
            // `apply_queued` has already moved `current` to the new release, so a start that never
            // produced a game goes back like a game that came up and stopped.
            Err(error) => match watch.take() {
                Some(w) => {
                    roll_back(&shared, dir, &config, &w, &error);
                    if shared.shutdown.load(Ordering::SeqCst) {
                        return Ok(());
                    }
                    continue;
                }
                None => return Err(error),
            },
        };
        {
            let mut state = shared.state.lock().unwrap();
            state.engine_pid = Some(child.id());
            state.engine_started = Some(Instant::now());
        }
        // The new release's time to come up starts with its game.
        if let Some(w) = &mut watch {
            w.deadline = Instant::now() + w.timeout;
        }
        let wrapped = !config.launch.wrapper.trim().is_empty();
        let exit = supervise(&shared, &mut child, wrapped, &console, &mut watch);
        // A game that ended for good has no one to start it again: its players are sent away. Any other end is
        // a restart or a crash: they were held, or are now.
        let for_good = matches!(exit, Exit::Stopped)
            && (watch.is_none() || shared.shutdown.load(Ordering::SeqCst));
        shared.proxy(|p| p.game_exited(for_good));
        {
            let mut state = shared.state.lock().unwrap();
            state.engine_pid = None;
            state.engine_started = None;
        }
        match config::sync_back(dir, &written) {
            Ok(keys) if !keys.is_empty() => note(
                &shared,
                "INFO",
                &format!(
                    "Copied into server.toml what the game changed: {}",
                    keys.join(", ")
                ),
            ),
            Ok(_) => {}
            Err(e) => note(
                &shared,
                "WARN",
                &format!("Could not update server.toml: {e}"),
            ),
        }
        let stopped_since = run_after(&shared, dir, &config, &exit, &console, &force_stop);
        // Started on another release, the game never came up: back to the release before.
        if let Some(w) = watch.take() {
            let reason = match &exit {
                Exit::Crashed(status) => format!("the game stopped ({status})"),
                Exit::NotUp => "the game wasn't up in time".into(),
                Exit::Stopped => "the game stopped before it was up".into(),
                Exit::Restart => "the game was restarted before it was up".into(),
            };
            roll_back(&shared, dir, &config, &w, &reason);
            if stopped_since
                || matches!(exit, Exit::Stopped) && shared.shutdown.load(Ordering::SeqCst)
            {
                return Ok(());
            }
            continue;
        }
        if stopped_since {
            shared.proxy(|p| p.game_exited(true));
            return Ok(());
        }
        let status = match exit {
            Exit::Stopped => {
                if shared.shutdown.load(Ordering::SeqCst) {
                    return Ok(());
                }
                shared.set_phase(Phase::Stopped);
                if wait_stopped(&shared, &console) {
                    continue;
                }
                return Ok(());
            }
            Exit::NotUp => continue,
            // A restore or update asked for is applied at the head of the loop, before every start.
            Exit::Restart => continue,
            Exit::Crashed(status) => status,
        };
        {
            let mut state = shared.state.lock().unwrap();
            state.crashes += 1;
            state.last_crash = Some(status.to_string());
        }
        if !config.engine.restart_on_crash {
            shared.proxy(|p| p.game_exited(true));
            return Err(format!(
                "the game stopped unexpectedly ({status}); engine.restart_on_crash is off"
            ));
        }
        let now = Instant::now();
        crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
        crashes.push(now);
        if crashes.len() >= MAX_CRASHES {
            shared.proxy(|p| p.game_exited(true));
            return Err(format!(
                "the game stopped unexpectedly {MAX_CRASHES} times in {} minutes: not restarting it. \
                 See logs/latest.log and crash-reports/",
                CRASH_WINDOW.as_secs() / 60
            ));
        }
        let wait = backoff(crashes.len());
        note(
            &shared,
            "WARN",
            &format!(
                "The game stopped unexpectedly ({status}); restarting in {} s",
                wait.as_secs()
            ),
        );
        shared.set_phase(Phase::Restarting);
        if !wait_restart(&shared, &console, &force_stop, wait) {
            return Ok(());
        }
    }
}

/// Waits before the game starts again after a crash; false once something ends the server. The
/// supervise loop is not running then, so the console, a signal and a panel are looked at here.
fn wait_restart(
    shared: &Arc<Shared>,
    console: &mpsc::Receiver<String>,
    force_stop: &AtomicBool,
    wait: Duration,
) -> bool {
    let until = Instant::now() + wait;
    loop {
        // A panel's force-stop must end the supervisor instead of starting another engine.
        if force_stop.load(Ordering::SeqCst) {
            handle_force_stop(shared);
            return false;
        }
        let typed = stop_typed(
            shared,
            console,
            "The game restarts by itself after a crash: type `stop` to end the server",
        );
        if typed || signals::requests() > 0 || shared.stop.load(Ordering::SeqCst) {
            shared.proxy(|p| p.game_exited(true));
            return false;
        }
        // Only now, so that a stop from the last sleep still counts.
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        thread::sleep(left.min(Duration::from_millis(100)));
    }
}

const HOOK_RUNNING: &str =
    "A command of server.toml's [launch] is running, not the game: type `stop` to end the server";

/// Console lines typed while no game reads them: whether one asks to stop. `other` answers the rest.
fn stop_typed(shared: &Shared, console: &mpsc::Receiver<String>, other: &str) -> bool {
    let mut stop = false;
    while let Ok(line) = console.try_recv() {
        match line.trim().trim_start_matches('/') {
            "stop" | "horizon:force-stop" => stop = true,
            _ => note(shared, "INFO", other),
        }
    }
    stop
}

/// `[launch] before`. `Ok(false)` when the server was stopped meanwhile; an error when it failed, and
/// the game must not start.
fn run_before(
    shared: &Arc<Shared>,
    dir: &Path,
    console: &mpsc::Receiver<String>,
    force_stop: &AtomicBool,
) -> Result<bool, String> {
    let launch = Config::load(dir)?.launch;
    let line = launch.before.trim();
    if line.is_empty() {
        return Ok(true);
    }
    shared.set_phase(Phase::Starting);
    note(shared, "INFO", "Running the command before the game");
    let ended = hooks::run(shared, dir, "before", line, &launch, &[], || {
        stop_typed(shared, console, HOOK_RUNNING)
            || force_stop.load(Ordering::SeqCst)
            || signals::requests() > 0
            || shared.stop.load(Ordering::SeqCst)
    });
    match ended {
        hooks::Ended::Done => Ok(true),
        hooks::Ended::Stopped => {
            handle_force_stop(shared);
            shared.proxy(|p| p.game_exited(true));
            Ok(false)
        }
        hooks::Ended::Failed(why) => {
            shared.proxy(|p| p.game_exited(true));
            Err(format!(
                "the command before the game failed ({why}), so the game did not start (server.toml, launch.before)"
            ))
        }
    }
}

/// `[launch] after`, once the game has ended however it did. The first request to stop lets the command
/// finish and starts no other game; the next one ends the command too. Whether such a request came.
fn run_after(
    shared: &Arc<Shared>,
    dir: &Path,
    config: &Config,
    exit: &Exit,
    console: &mpsc::Receiver<String>,
    force_stop: &AtomicBool,
) -> bool {
    let line = config.launch.after.trim();
    if line.is_empty() || force_stop.load(Ordering::SeqCst) {
        return false;
    }
    let how = match exit {
        Exit::Stopped => "stopped",
        Exit::Restart => "restarted",
        Exit::Crashed(_) | Exit::NotUp => "crashed",
    };
    // A request still in `stop` is the first one, taken below, not a second.
    let mut stopping =
        shared.shutdown.load(Ordering::SeqCst) && !shared.stop.load(Ordering::SeqCst);
    let mut asked = false;
    // No game runs any more: `running` would tell a waiting `restart` that the new one is up.
    shared.set_phase(if matches!(exit, Exit::Stopped) {
        Phase::Stopping
    } else {
        Phase::Restarting
    });
    note(shared, "INFO", "Running the command after the game");
    let mut handled = signals::requests();
    let vars = [("HORIZON_SERVER_EXIT", how)];
    let ended = hooks::run(shared, dir, "after", line, &config.launch, &vars, || {
        let requests = signals::requests();
        let request = stop_typed(shared, console, HOOK_RUNNING)
            | shared.stop.swap(false, Ordering::SeqCst)
            | (requests > handled);
        handled = requests;
        if force_stop.load(Ordering::SeqCst) || (request && stopping) {
            asked = true;
            return true;
        }
        if request {
            (asked, stopping) = (true, true);
            shared.shutdown.store(true, Ordering::SeqCst);
            shared.set_phase(Phase::Stopping);
        }
        false
    });
    match ended {
        hooks::Ended::Done => {}
        hooks::Ended::Stopped => note(shared, "WARN", "Ended the command after the game"),
        hooks::Ended::Failed(why) => note(
            shared,
            "WARN",
            &format!("The command after the game failed ({why})"),
        ),
    }
    if asked {
        shared.shutdown.store(true, Ordering::SeqCst);
    }
    asked
}

/// The restore and the release switch asked for since the last start, done now: the world is
/// replaced and `current` moved before the next game starts. The switch's [`Watch`], if any.
fn apply_queued(shared: &Shared, dir: &Path, config: &Config) -> Option<Watch> {
    let (restore, pending) = {
        let mut restore = shared.restore.lock().unwrap();
        let mut update = shared.update.lock().unwrap();
        // The start this comes before serves the request; left set, it would stop the new game.
        shared.restart.store(false, Ordering::SeqCst);
        (restore.take(), update.pending.take())
    };
    if let Some(crate::api::PendingRestore {
        name,
        dimension,
        backups,
    }) = restore
    {
        let done = match &dimension {
            Some(d) => backup::restore_dimension_in(dir, config, &backups, &name, d),
            None => backup::restore_in(dir, config, &backups, &name),
        };
        let name = match &dimension {
            Some(d) => format!("{name} ({d})"),
            None => name,
        };
        match done {
            Ok(Some(old)) => note(
                shared,
                "INFO",
                &format!(
                    "Restored {name}; the world it replaced is in {}",
                    old.display()
                ),
            ),
            Ok(None) => note(shared, "INFO", &format!("Restored {name}")),
            Err(e) => note(shared, "ERROR", &format!("Could not restore {name}: {e}")),
        }
    }
    pending.and_then(|(to, timeout)| switch(shared, dir, config, &to, timeout))
}

/// With the game stopped: backs the world up, points `current` at the release `to` and checks that its game
/// loads on this system. What to watch while it starts; `None` when it stayed on the release it was on.
fn switch(
    shared: &Shared,
    dir: &Path,
    config: &Config,
    to: &str,
    timeout: Duration,
) -> Option<Watch> {
    // `Instant + Duration` panics past its range: this runs after nothing is switched yet.
    let timeout = timeout.min(crate::api::MAX_UPDATE_TIMEOUT);
    let Some(install) = shared.install.as_ref() else {
        shared.finish_update(
            false,
            "Not updated: this horizon-server wasn't installed".into(),
        );
        return None;
    };
    let Some(from) = install.current() else {
        shared.finish_update(false, "Not updated: `current` points at no release".into());
        return None;
    };
    let made = backup::file_name(std::time::SystemTime::now(), Some(&update::backup_name(to)))
        .and_then(|file| backup::create(dir, config, &file).map(|_| file));
    let backup = match made {
        Ok(file) => file,
        Err(e) => {
            shared.finish_update(false, format!("Stayed on {from}: the backup failed: {e}"));
            return None;
        }
    };
    note(
        shared,
        "INFO",
        &format!(
            "Backed up the world to {}; switching from {from} to {to}",
            backup::display_path(config, &backup)
        ),
    );
    let previous = install.previous();
    if let Err(e) = install.switch(to) {
        shared.finish_update(false, format!("Stayed on {from}: {e}"));
        return None;
    }
    if let Err(e) =
        launch::program_in(config, dir, Some(install)).and_then(|p| engine::check_starts(&p))
    {
        let back = install
            .switch_back(&from, previous.as_deref())
            .err()
            .map_or(String::new(), |e| format!(" ({e})"));
        shared.finish_update(false, format!("Stayed on {from}{back}: {e}"));
        return None;
    }
    shared.update.lock().unwrap().busy = Some(format!("Starting the game on {to}"));
    Some(Watch {
        from,
        to: to.to_owned(),
        previous,
        backup,
        timeout,
        deadline: Instant::now() + timeout,
        keep: config.updates.keep,
    })
}

/// The game is up on the release switched to: the update is done, and the old releases beyond the ones
/// kept are deleted.
fn came_up(shared: &Shared, w: &Watch) {
    let mut message = format!("Now on {} (was {}): the game is up", w.to, w.from);
    if let Some(install) = &shared.install {
        let (removed, failed) = install.prune(w.keep);
        let pruned = update::pruned(&removed, &failed);
        if !pruned.is_empty() {
            message = format!("{message}. {pruned}");
        }
    }
    shared.finish_update(true, message);
}

/// Undoes a switch whose game never came up: `current` back on the release before, and the world as it
/// was just before the switch (the one the new game left is kept in the backups folder).
fn roll_back(shared: &Shared, dir: &Path, config: &Config, w: &Watch, reason: &str) {
    note(
        shared,
        "ERROR",
        &format!(
            "The game on {} didn't come up ({reason}): going back to {}",
            w.to, w.from
        ),
    );
    let Some(install) = shared.install.as_ref() else {
        return;
    };
    if let Err(e) = install.switch_back(&w.from, w.previous.as_deref()) {
        shared.finish_update(
            false,
            format!(
                "{} didn't come up ({reason}), and going back to {} failed: {e}",
                w.to, w.from
            ),
        );
        return;
    }
    let world = match backup::restore(dir, config, &w.backup) {
        Ok(Some(old)) => format!(
            "; the world is back as it was before the switch (the one {} left is in {})",
            w.to,
            old.display()
        ),
        Ok(None) => "; the world is back as it was before the switch".into(),
        Err(e) => format!("; the world couldn't be put back from {}: {e}", w.backup),
    };
    shared.finish_update(
        false,
        format!(
            "Rolled back to {}: {} didn't come up ({reason}){world}",
            w.from, w.to
        ),
    );
}

/// Readiness was confirmed for the current game process after its `Done` line.
fn up(shared: &Shared) -> bool {
    let state = shared.state.lock().unwrap();
    state.phase == Phase::Running && state.engine_pid.is_some()
}

/// Looks for a newer release a minute after the start and then every 6 hours (installed servers only;
/// `HORIZON_NO_UPDATE_CHECK=1` turns it off). It only tells: updating stays the owner's choice.
fn check_updates(shared: Arc<Shared>) {
    let Some(install) = shared.install.clone() else {
        return;
    };
    if std::env::var_os("HORIZON_NO_UPDATE_CHECK").is_some_and(|v| !v.is_empty() && v != "0") {
        return;
    }
    let _ = thread::Builder::new()
        .name("update-check".into())
        .spawn(move || {
            thread::sleep(Duration::from_secs(60));
            loop {
                if let (Ok(release), Some(current)) = (update::release(&install, None), install.current()) {
                    let newer = update::update_available(&release.tag, &current)
                        .then_some(release.tag);
                    let told = shared.update.lock().unwrap().available.clone();
                    if let Some(tag) = newer.as_ref().filter(|t| told.as_ref() != Some(*t)) {
                        note(
                            &shared,
                            "INFO",
                            &format!(
                                "Horizon {tag} is out (this server runs {current}): `horizon-server update` \
                                 installs it, and goes back by itself if it doesn't start"
                            ),
                        );
                    }
                    shared.update.lock().unwrap().available = newer;
                }
                thread::sleep(Duration::from_secs(6 * 3600));
            }
        });
}

/// The wait before the restart that follows the `crashes`th recent crash.
fn backoff(crashes: usize) -> Duration {
    let doublings = u32::try_from(crashes.saturating_sub(1))
        .unwrap_or(u32::MAX)
        .min(16);
    (FIRST_BACKOFF * 2u32.pow(doublings)).min(MAX_BACKOFF)
}

/// The supervisor's own stdin, line by line (nothing when it has none, as under a service manager).
fn console_lines(
    stdin: impl Read + Send + 'static,
    shared: Arc<Shared>,
    force_stop: Arc<AtomicBool>,
) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("console".into())
        .spawn(move || {
            for line in output_lines(stdin) {
                if line.trim().trim_start_matches('/') == "horizon:force-stop" {
                    force_stop.store(true, Ordering::SeqCst);
                }
                if tx.send(line).is_err() {
                    break;
                }
                shared.wake();
            }
        });
    rx
}

/// Copies the game's output to ours and to the API's log, line by line. The message of a game's INFO
/// log line (`[12:00:00] [Server thread/INFO]: Done (…`), from the first `/INFO]: ` on; "" for any other line.
fn info_message(line: &str) -> &str {
    line.split_once("/INFO]: ").map_or("", |(_, m)| m)
}

fn is_done_message(message: &str) -> bool {
    message.starts_with("Done (")
}

/// Marks the process ready only if it is still the current process in its startup phase. Called by
/// the readiness probe once the game's control endpoint answers for real — after its post-`Done`
/// initial save and the startup-control handover, as vanilla sends `serverStarted` after
/// `saveEverything` at the end of `initServer` — never at the `Done` line itself. The started
/// notification goes out before waiters are woken, so no dispatch can answer ahead of it.
fn mark_running(shared: &Shared, pid: u32) -> bool {
    {
        let mut state = shared.state.lock().unwrap();
        if state.engine_pid != Some(pid) || state.phase != Phase::Starting {
            return false;
        }
        state.phase = Phase::Running;
        state.done_seen = false;
    }
    shared.emit("phase", json!({ "phase": "running" }));
    crate::management::started(shared);
    shared.phase_changed.notify_all();
    // The proxy lets its held players in from the supervise loop.
    shared.wake();
    true
}

/// After vanilla's startup line, wait for a usable status reply. Older game builds do not have the
/// temporary startup endpoint, and No AI deliberately omits the control endpoint, so a missing or
/// refused endpoint is a valid readiness signal only before this process has answered once.
fn wait_for_ready(shared: Arc<Shared>, pid: u32) {
    let mut seen_endpoint = false;
    loop {
        let starting = {
            let state = shared.state.lock().unwrap();
            state.engine_pid == Some(pid) && state.phase == Phase::Starting
        };
        if !starting {
            return;
        }

        match engine::Control::connect(&shared.dir) {
            Ok(mut control) => {
                seen_endpoint = true;
                if control
                    .ask("server-status")
                    .is_ok_and(|reply| reply.get("error").is_none())
                {
                    mark_running(&shared, pid);
                    return;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) && !seen_endpoint =>
            {
                mark_running(&shared, pid);
                return;
            }
            Err(_) => {}
        }
        thread::sleep(READY_PROBE_INTERVAL);
    }
}

/// The game's output or a console's input, line by line until it ends, each without its `\n` or
/// `\r\n` like [`BufRead::lines`]. Bytes that aren't UTF-8 (a Windows code page, a native library,
/// half a character left by a backspace) become `U+FFFD` instead of ending the reading: that would
/// close the pipe while the game still writes, and it then panics with "Broken pipe" on its next
/// `println!`; a console would take no more commands, `stop` included.
pub(crate) fn output_lines(from: impl Read) -> impl Iterator<Item = String> {
    let mut from = BufReader::new(from);
    let mut bytes = Vec::new();
    std::iter::from_fn(move || {
        bytes.clear();
        loop {
            match from.read_until(b'\n', &mut bytes) {
                Ok(0) => return None,
                Ok(_) => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
        }
        Some(String::from_utf8_lossy(&bytes).into_owned())
    })
}

fn pump(
    shared: &Arc<Shared>,
    pid: u32,
    from: impl Read + Send + 'static,
    to_stderr: bool,
    closed: Arc<AtomicBool>,
) {
    let shared = shared.clone();
    let _ = thread::Builder::new()
        .name("engine-log".into())
        .spawn(move || {
            let mut readiness_started = false;
            for line in output_lines(from) {
                if to_stderr {
                    eprintln!("{line}");
                } else {
                    println!("{line}");
                    // The game's own message, not text a player put in it: chat is logged after
                    // `/INFO]: <name> `, so a player typing `/INFO]: Stopping server` matches nothing.
                    let message = info_message(&line);
                    if is_done_message(message) && !readiness_started {
                        readiness_started = true;
                        // The post-`Done` window opens here: dispatch waits for readiness from now
                        // on (management.rs), while the probe below still decides when that is.
                        shared.note_done_seen(pid);
                        let ready = shared.clone();
                        let _ = thread::Builder::new()
                            .name("engine-readiness".into())
                            .spawn(move || wait_for_ready(ready, pid));
                    } else if (message.starts_with("Stopping server")
                        || message.starts_with("Stopping in "))
                        && shared.state.lock().unwrap().engine_pid == Some(pid)
                    {
                        // The game's own `stop` (a command in the game, not the supervisor's), or the
                        // start of the wait `[transfer]` makes before it, so a proxy hears of it then.
                        crate::management::stopping(&shared);
                        // `/restart` in the game too: its players are held before its kick comes.
                        shared.proxy(|proxy| proxy.game_stopping_if_current(pid));
                    }
                }
                shared.log_line(line);
            }
            // The game's output ends when it exits: the supervise loop looks at once.
            closed.store(true, Ordering::SeqCst);
            shared.wake();
        });
}

/// Every second, the game's RAM, CPU and status, for `status` and the panel's graphs.
fn sample(shared: Arc<Shared>) {
    let _ = thread::Builder::new()
        .name("sampler".into())
        .spawn(move || {
            let mut control: Option<engine::Control> = None;
            let mut previous: Option<(u32, Instant, f64)> = None;
            loop {
                thread::sleep(Duration::from_secs(1));
                let (pid, running) = {
                    let state = shared.state.lock().unwrap();
                    (state.engine_pid, state.phase == Phase::Running)
                };
                let Some(pid) = pid else {
                    control = None;
                    previous = None;
                    shared.state.lock().unwrap().sample = serde_json::Value::Null;
                    continue;
                };
                let now = Instant::now();
                let cpu = horizon_platform::bench::cpu_seconds(pid);
                let cpu_percent = match (previous, cpu) {
                    (Some((p, at, before)), Some(cpu)) if p == pid => {
                        Some((cpu - before) / now.duration_since(at).as_secs_f64() * 100.0)
                    }
                    _ => None,
                };
                previous = cpu.map(|c| (pid, now, c));
                if !running {
                    control = None;
                } else if control.is_none() {
                    control = engine::Control::connect(&shared.dir).ok();
                }
                let game = control
                    .as_mut()
                    .map(|c| c.ask("server-status"))
                    .transpose()
                    .unwrap_or_else(|_| {
                        control = None;
                        None
                    });
                let rss = horizon_platform::bench::rss_bytes(pid);
                shared.record(json!({
                    "t": std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs()),
                    "tps": game.as_ref().and_then(|g| g["tps"].as_f64()),
                    "mspt": game.as_ref().and_then(|g| g["mspt"]["average"].as_f64()),
                    "mspt_p95": game.as_ref().and_then(|g| g["mspt"]["p95"].as_f64()),
                    "rss_bytes": rss,
                    "cpu_percent": cpu_percent,
                    "players": game.as_ref().and_then(|g| g["players"].as_array().map(Vec::len)),
                }));
                shared.state.lock().unwrap().sample = json!({
                    "pid": pid,
                    "rss_bytes": rss,
                    "cpu_percent": cpu_percent,
                    "game": game,
                });
            }
        });
}

/// Automatic backups every `backups.every` while the game runs, keeping the last `backups.keep`.
fn schedule_backups(shared: Arc<Shared>) {
    let _ = thread::Builder::new()
        .name("backups".into())
        .spawn(move || {
            // The last automatic backup, and how old it was at that moment. The newest one in
            // the folder counts too: a server that is ended before the interval has passed
            // would otherwise never get one.
            let mut last: Option<(Instant, Duration)> = None;
            // A restart refused the last try: the zip was not made, so the next
            // tick tries again instead of waiting out another whole interval.
            let mut retry = false;
            loop {
                thread::sleep(Duration::from_secs(30));
                let Ok(config) = Config::load(&shared.dir) else {
                    continue;
                };
                let Ok(Some(every)) = config.backups.interval() else {
                    continue;
                };
                let now = Instant::now();
                let made = *last.get_or_insert_with(|| {
                    let age = backup::auto_age(&shared.dir, &config, std::time::SystemTime::now());
                    (now, age.unwrap_or(Duration::MAX))
                });
                if shared.state.lock().unwrap().phase != Phase::Running {
                    continue;
                }
                if !backup_due(made, every, retry, now) {
                    continue;
                }
                retry = false;
                last = Some((now, Duration::ZERO));
                match shared.back_up_with_config(&backup::auto_name(std::time::SystemTime::now())) {
                    Ok(made) => {
                        note(
                            &shared,
                            "INFO",
                            &format!("Backed up to {}", made.path.display()),
                        );
                        let pruned = backup::prune(
                            &shared.dir,
                            &made.config,
                            made.config.backups.keep as usize,
                        );
                        if !pruned.is_empty() {
                            note(
                                &shared,
                                "INFO",
                                &format!("Deleted older backups: {}", pruned.join(", ")),
                            );
                        }
                    }
                    Err(e) => {
                        retry = e == crate::api::RESTARTING;
                        note(
                            &shared,
                            "WARN",
                            &format!("The automatic backup failed: {e}"),
                        );
                    }
                }
            }
        });
}

/// Whether the automatic backup is due: the interval has passed since the last
/// one (`last`: a moment, and that backup's age then), or that one was refused
/// because a restart still had the old game saving.
fn backup_due(last: (Instant, Duration), every: Duration, retry: bool, now: Instant) -> bool {
    let (at, age) = last;
    retry || now.duration_since(at).saturating_add(age) >= every
}

/// How a finished game run is classified (the `supervise` loop's exit match):
/// not-up first, then a requested restart — unless a shutdown was asked for
/// since, which wins over both restart paths — then a clean stop, else crash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExitKind {
    NotUp,
    Restart,
    /// `/restart` in game: the restart exit code, with its log/phase side effects.
    RestartByCode,
    Stopped,
    Crashed,
}

fn classify_exit(
    code: Option<i32>,
    not_up: bool,
    restart: bool,
    shutdown: bool,
    stopping: bool,
) -> ExitKind {
    if not_up {
        return ExitKind::NotUp;
    }
    if restart && !shutdown {
        return ExitKind::Restart;
    }
    if code == Some(engine::RESTART_EXIT_CODE) && !shutdown {
        return ExitKind::RestartByCode;
    }
    if stopping || code == Some(0) {
        return ExitKind::Stopped;
    }
    ExitKind::Crashed
}

/// Consume the request together with the work queued for that restart. A refused
/// restore must never replace a world on an unrelated future start.
fn take_restart(shared: &Shared) -> bool {
    if !shared.restart.load(Ordering::SeqCst) {
        return false;
    }
    let mut restore = shared.restore.lock().unwrap();
    let mut update = shared.update.lock().unwrap();
    shared.restart.store(false, Ordering::SeqCst);
    let Err(reason) = shared.check_restart() else {
        return true;
    };
    let restoring = restore.take().is_some();
    let switching = update.pending.take().is_some();
    drop(update);
    drop(restore);
    if switching {
        shared.finish_update(false, reason);
    } else {
        note(shared, "ERROR", &reason);
    }
    if restoring {
        note(
            shared,
            "WARN",
            "Restore cancelled. Fix server.toml and request the restore again.",
        );
    }
    false
}

/// Only a later signal escalates a graceful stop. Several between two polls are one: a start
/// script that traps Ctrl-C hands it on right after the terminal did. Repeated console and API
/// requests must let the game finish saving.
fn force_stop_requested(stopping: bool, new_signals: u32) -> bool {
    stopping && new_signals > 0
}

/// Runs one engine process to its end: console lines in, the log out, and a clean `stop` when asked.
fn supervise(
    shared: &Arc<Shared>,
    child: &mut Child,
    wrapped: bool,
    console: &mpsc::Receiver<String>,
    watch: &mut Option<Watch>,
) -> Exit {
    let pid = child.id();
    // `[launch] wrapper`: the child is the wrapper, and the game may be a process under it.
    let kill = |child: &mut Child| {
        if wrapped {
            hooks::kill_tree(child)
        } else {
            child.kill()
        }
    };
    shared.proxy(|proxy| proxy.game_starting(pid));
    let output_closed = Arc::new(AtomicBool::new(false));
    if let Some(out) = child.stdout.take() {
        pump(shared, pid, out, false, output_closed.clone());
    }
    if let Some(err) = child.stderr.take() {
        pump(shared, pid, err, true, output_closed.clone());
    }
    // Looks left at 1 ms once the output closed: the process is reapable a moment later.
    let mut closing_looks = 200;
    let mut stdin = EngineWriter::new(child.stdin.take());
    let mut stopping: Option<Instant> = None;
    let mut restart = false;
    let mut not_up = false;
    let mut handled = signals::requests();
    let mut announced = false;
    loop {
        let child_status = match child.try_wait() {
            Ok(status) => status,
            Err(e) => {
                note(shared, "ERROR", &format!("Lost track of the game: {e}"));
                return Exit::Stopped;
            }
        };
        if child_status.is_none() {
            if !announced && up(shared) {
                announced = true;
                shared.proxy(crate::proxy::Proxy::game_up);
            }
            if let Some(w) = watch.as_ref() {
                if up(shared) {
                    came_up(shared, w);
                    *watch = None;
                } else if Instant::now() > w.deadline && stopping.is_none() {
                    note(
                        shared,
                        "WARN",
                        &format!("The game on {} isn't up in time: stopping it", w.to),
                    );
                    not_up = true;
                    stopping = Some(Instant::now());
                    let _ = kill(child);
                }
            }
        }
        while let Ok(line) = console.try_recv() {
            let command = line.trim().trim_start_matches('/');
            if command.split_whitespace().next() == Some("restart")
                && let Err(error) = shared.check_restart()
            {
                note(shared, "ERROR", &error);
                continue;
            }
            if command == "horizon:force-stop" {
                handle_force_stop(shared);
                restart = false;
                not_up = false;
                stopping = Some(Instant::now());
                if let Err(error) = kill(child) {
                    note(
                        shared,
                        "WARN",
                        &format!("Could not force-stop the game: {error}"),
                    );
                }
                continue;
            }
            // `stop` on the supervisor's own stdin (`run` in a terminal, a hosting panel's console) ends the
            // supervisor too, as before: such hosts wait for the process to exit. A `stop` that reaches the game
            // another way (in game, RCON, `horizon-server cmd`) leaves the supervisor and its API up.
            if command == "stop" {
                shared.shutdown.store(true, Ordering::SeqCst);
                // A shutdown asked for since a restart request wins over it, as
                // on the force-stop and signal/API-stop paths below.
                restart = false;
                shared.proxy(crate::proxy::Proxy::closing);
                if stopping.is_none() {
                    stopping = Some(Instant::now());
                    shared.set_phase(Phase::Stopping);
                    crate::management::stopping(shared);
                    stdin.request_stop();
                }
            } else if stopping.is_none() {
                stdin.send(shared, line);
            }
        }
        let requests = signals::requests();
        let new_signals = requests.saturating_sub(handled);
        let asked = shared.stop.swap(false, Ordering::SeqCst) || new_signals > 0;
        handled = requests;
        if new_signals > 0 {
            shared.shutdown.store(true, Ordering::SeqCst);
        }
        if take_restart(shared) && stopping.is_none() {
            restart = true;
            note(shared, "INFO", "Restarting the server");
            // Before the game stops, so that its kick is not what the players see.
            shared.proxy(crate::proxy::Proxy::game_stopping);
            stopping = Some(Instant::now());
            shared.set_phase(Phase::Restarting);
            crate::management::stopping(shared);
            stdin.request_stop();
        }
        if asked {
            restart = false;
            shared.proxy(crate::proxy::Proxy::closing);
            let force_stop = force_stop_requested(stopping.is_some(), new_signals);
            if stopping.is_none() {
                note(shared, "INFO", "Stopping the server");
                stopping = Some(Instant::now());
                shared.set_phase(Phase::Stopping);
                crate::management::stopping(shared);
                stdin.request_stop();
            }
            if force_stop {
                note(shared, "WARN", "Stopping the game at once, without saving");
                let _ = kill(child);
            }
        }
        stdin.try_send_stop();
        if stopping.is_some_and(|t| t.elapsed() > STOP_TIMEOUT) {
            note(
                shared,
                "WARN",
                &format!(
                    "The game did not stop within {} s: killing it",
                    STOP_TIMEOUT.as_secs()
                ),
            );
            let _ = kill(child);
            stopping = Some(Instant::now());
        }
        if let Some(status) = child_status {
            return match classify_exit(
                status.code(),
                not_up,
                restart,
                shared.shutdown.load(Ordering::SeqCst),
                stopping.is_some(),
            ) {
                ExitKind::NotUp => Exit::NotUp,
                ExitKind::Restart => Exit::Restart,
                ExitKind::RestartByCode => {
                    note(shared, "INFO", "Restarting the server");
                    shared.set_phase(Phase::Restarting);
                    Exit::Restart
                }
                ExitKind::Stopped => Exit::Stopped,
                ExitKind::Crashed => Exit::Crashed(status),
            };
        }
        let closing = closing_looks > 0 && output_closed.load(Ordering::SeqCst);
        if closing {
            closing_looks -= 1;
        }
        thread::park_timeout(if closing {
            Duration::from_millis(1)
        } else {
            SUPERVISE_INTERVAL
        });
    }
}

/// Keeps the supervisor and its API alive after the game stops, until a start/restart or shutdown arrives.
/// The supervisor's stdin still answers: `stop` ends it, `start` starts the game again.
fn wait_stopped(shared: &Arc<Shared>, console: &mpsc::Receiver<String>) -> bool {
    loop {
        while let Ok(line) = console.try_recv() {
            match line.trim().trim_start_matches('/') {
                "stop" | "horizon:force-stop" => shared.shutdown.store(true, Ordering::SeqCst),
                "start" => shared.restart.store(true, Ordering::SeqCst),
                _ => note(
                    shared,
                    "INFO",
                    "The game is stopped: type `start` to start it, `stop` to end the server",
                ),
            }
        }
        if shared.shutdown.load(Ordering::SeqCst) {
            return false;
        }
        if signals::requests() > 0 {
            shared.shutdown.store(true, Ordering::SeqCst);
            return false;
        }
        if shared.restart.swap(false, Ordering::SeqCst) {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// The shared effect of a panel's force-stop. The caller kills the engine child; there is no
/// point waiting for it to save when the panel asked for an immediate stop.
fn handle_force_stop(shared: &Arc<Shared>) {
    shared.shutdown.store(true, Ordering::SeqCst);
    shared.restart.store(false, Ordering::SeqCst);
    shared.set_phase(Phase::Stopping);
    crate::management::stopping(shared);
}

/// Writes console lines to the engine on a separate thread with a bounded queue. A full pipe
/// must never hold up the supervise loop, which is the only place that reads force-stop.
#[derive(Default)]
struct EngineWriter {
    sender: Option<mpsc::SyncSender<String>>,
    pending_stop: Option<String>,
    warned_full: bool,
}

impl EngineWriter {
    fn new(stdin: Option<std::process::ChildStdin>) -> Self {
        let Some(stdin) = stdin else {
            return Self::default();
        };
        let (sender, receiver) = mpsc::sync_channel(64);
        thread::Builder::new()
            .name("engine-stdin".into())
            .spawn(move || {
                let mut stdin = stdin;
                for line in receiver {
                    if writeln!(stdin, "{line}")
                        .and_then(|()| stdin.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .expect("spawn the engine stdin writer");
        Self {
            sender: Some(sender),
            ..Self::default()
        }
    }

    // Keep the command outside the disposable queue until the next free slot.
    // The supervisor stops admitting ordinary input once shutdown starts.
    fn request_stop(&mut self) {
        self.pending_stop.get_or_insert_with(|| "stop".to_owned());
    }

    fn try_send_stop(&mut self) {
        if let Some(line) = self.pending_stop.take()
            && let Some(sender) = &self.sender
            && let Err(mpsc::TrySendError::Full(line)) = sender.try_send(line)
        {
            self.pending_stop = Some(line);
        }
    }

    fn send(&mut self, shared: &Arc<Shared>, line: String) {
        let Some(sender) = self.sender.as_ref() else {
            return;
        };
        match sender.try_send(line) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) if !self.warned_full => {
                self.warned_full = true;
                note(
                    shared,
                    "WARN",
                    "The game is not reading stdin; dropping console input",
                );
            }
            Err(mpsc::TrySendError::Full(_)) => {}
            Err(mpsc::TrySendError::Disconnected(_)) => self.sender = None,
        }
    }
}

#[cfg(test)]
mod tests;
