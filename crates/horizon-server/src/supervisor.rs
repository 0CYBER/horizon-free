//! `horizon-server run`: writes `server.properties` from `server.toml`, runs the engine with the console on
//! stdin, serves the control API, stops the game cleanly on Ctrl-C, SIGTERM or `stop`, and restarts it when
//! it crashes (docs/server.md, sections 2 and 7). An update restarts the game on another release and goes
//! back by itself when the new game doesn't come up.

use crate::{
    api::{self, Phase, Shared},
    backup, engine, prune, signals,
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
    path::Path,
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

/// The folder's lock: one supervisor per server folder. Released when the process ends, even by a crash.
pub fn lock(dir: &Path) -> Result<File, String> {
    let state = dir.join(".horizon");
    std::fs::create_dir_all(&state).map_err(|e| format!("{}: {e}", state.display()))?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.join("lock"))
        .map_err(|e| e.to_string())?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => {
            Err(format!("a server is already running in {}", dir.display()))
        }
        Err(std::fs::TryLockError::Error(e)) => Err(e.to_string()),
    }
}

/// `attempt` (one that takes the folder's lock) retried for up to a second. A process another test
/// spawns holds a copy of the lock's descriptor between its fork and exec: the lock comes back once that
/// child has exec'd.
#[cfg(test)]
pub(crate) fn retried<T>(mut attempt: impl FnMut() -> Result<T, String>) -> Result<T, String> {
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
    let _lock = lock(dir)?;
    let shared = Shared::new(dir);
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
    match config.panel.address() {
        Ok(Some(address)) => match crate::panel::start(shared.clone(), address) {
            Ok(()) => note(
                &shared,
                "INFO",
                &format!(
                    "Web panel on http://{address} (`horizon-server panel` prints a login link)"
                ),
            ),
            Err(e) => note(
                &shared,
                "WARN",
                &format!("The web panel can't listen on {address}: {e}"),
            ),
        },
        Ok(None) => {}
        Err(e) => note(&shared, "WARN", &e),
    }
    sample(shared.clone());
    crate::events::poll_game(shared.clone());
    crate::discord::start(shared.clone(), config.discord.clone());
    schedule_backups(shared.clone());
    check_updates(shared.clone());
    // `[proxy]` is decided here, once: its listener lives as long as the supervisor.
    let game_port = start_proxy(&shared, dir, &config)?;
    let force_stop = Arc::new(AtomicBool::new(false));
    let console = console_lines(force_stop.clone());
    // Announce only after the control channel is ready. Hosting panels use this
    // to distinguish this protocol from older supervisors.
    println!("[horizon] force-stop-v1");
    let mut crashes: Vec<Instant> = Vec::new();
    let mut watch: Option<Watch> = None;
    let (mut program, mut resources) = (program, resources);
    loop {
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
        let exit = supervise(&shared, &mut child, &console, &mut watch);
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
        // Started on another release, the game never came up: back to the release before.
        if let Some(w) = watch.take() {
            let reason = match &exit {
                Exit::Crashed(status) => format!("the game stopped ({status})"),
                Exit::NotUp => "the game wasn't up in time".into(),
                Exit::Stopped => "the game stopped before it was up".into(),
                Exit::Restart => "the game was restarted before it was up".into(),
            };
            roll_back(&shared, dir, &config, &w, &reason);
            if matches!(exit, Exit::Stopped) && shared.shutdown.load(Ordering::SeqCst) {
                return Ok(());
            }
            continue;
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
        let until = Instant::now() + wait;
        while Instant::now() < until {
            // The supervise loop is not running during backoff: a panel's force-stop must
            // still end the supervisor here instead of starting another engine.
            if force_stop.load(Ordering::SeqCst) {
                handle_force_stop(&shared);
                return Ok(());
            }
            if signals::requests() > 0 || shared.stop.load(Ordering::SeqCst) {
                shared.proxy(|p| p.game_exited(true));
                return Ok(());
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

/// The restore and the release switch asked for since the last start, done now: the world is
/// replaced and `current` moved before the next game starts. The switch's [`Watch`], if any.
fn apply_queued(shared: &Shared, dir: &Path, config: &Config) -> Option<Watch> {
    let restore = shared.restore.lock().unwrap().take();
    if let Some((name, dimension)) = restore {
        let done = match &dimension {
            Some(d) => backup::restore_dimension(dir, config, &name, d),
            None => backup::restore(dir, config, &name),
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
    let pending = shared.update.lock().unwrap().pending.take();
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
            "Backed up the world to {}/{backup}; switching from {from} to {to}",
            backup::DIR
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
/// was just before the switch (the one the new game left is kept in backups/).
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
fn console_lines(force_stop: Arc<AtomicBool>) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("console".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if line.trim().trim_start_matches('/') == "horizon:force-stop" {
                    force_stop.store(true, Ordering::SeqCst);
                }
                if tx.send(line).is_err() {
                    break;
                }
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

/// The game's output, line by line until it ends, each without its `\n` or `\r\n` like
/// [`BufRead::lines`]. Bytes that aren't UTF-8 (a Windows code page, a native library) become
/// `U+FFFD` instead of ending the reading: that would close the pipe while the game still writes,
/// and it then panics with "Broken pipe" on its next `println!`.
fn output_lines(from: impl Read) -> impl Iterator<Item = String> {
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

fn pump(shared: &Arc<Shared>, pid: u32, from: impl Read + Send + 'static, to_stderr: bool) {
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
            let mut last = Instant::now();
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
                if shared.state.lock().unwrap().phase != Phase::Running {
                    continue;
                }
                let now = Instant::now();
                if !backup_due(last, every, retry, now) {
                    continue;
                }
                retry = false;
                last = now;
                match shared.back_up(&backup::auto_name(std::time::SystemTime::now())) {
                    Ok(path) => {
                        note(&shared, "INFO", &format!("Backed up to {}", path.display()));
                        let pruned = backup::prune(&shared.dir, config.backups.keep as usize);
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
/// one, or that one was refused because a restart still had the old game saving.
fn backup_due(last: Instant, every: Duration, retry: bool, now: Instant) -> bool {
    retry || now.duration_since(last) >= every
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

/// Runs one engine process to its end: console lines in, the log out, and a clean `stop` when asked.
fn supervise(
    shared: &Arc<Shared>,
    child: &mut Child,
    console: &mpsc::Receiver<String>,
    watch: &mut Option<Watch>,
) -> Exit {
    let pid = child.id();
    shared.proxy(|proxy| proxy.game_starting(pid));
    if let Some(out) = child.stdout.take() {
        pump(shared, pid, out, false);
    }
    if let Some(err) = child.stderr.take() {
        pump(shared, pid, err, true);
    }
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
                    let _ = child.kill();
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
                if let Err(error) = child.kill() {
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
            }
            if command == "stop" && stopping.is_none() {
                stopping = Some(Instant::now());
                shared.set_phase(Phase::Stopping);
                crate::management::stopping(shared);
            }
            stdin.send(shared, &line);
        }
        let requests = signals::requests();
        let signal = requests > handled;
        let asked = signal || shared.stop.swap(false, Ordering::SeqCst);
        handled = requests;
        if signal {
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
            stdin.send(shared, "stop");
        }
        if asked {
            restart = false;
            shared.proxy(crate::proxy::Proxy::closing);
            if stopping.is_none() {
                note(shared, "INFO", "Stopping the server");
                stopping = Some(Instant::now());
                shared.set_phase(Phase::Stopping);
                crate::management::stopping(shared);
                stdin.send(shared, "stop");
            } else if signal {
                // A second Ctrl-C (or signal) from a person: at once. A repeated API or management
                // stop does nothing more, as vanilla's second halt does: the game is saving.
                note(shared, "WARN", "Stopping the game at once, without saving");
                let _ = child.kill();
            }
        }
        if stopping.is_some_and(|t| t.elapsed() > STOP_TIMEOUT) {
            note(
                shared,
                "WARN",
                &format!(
                    "The game did not stop within {} s: killing it",
                    STOP_TIMEOUT.as_secs()
                ),
            );
            let _ = child.kill();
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
        thread::sleep(Duration::from_millis(50));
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
struct EngineWriter {
    sender: Option<mpsc::SyncSender<String>>,
    warned_full: bool,
}

impl EngineWriter {
    fn new(stdin: Option<std::process::ChildStdin>) -> Self {
        let Some(stdin) = stdin else {
            return Self {
                sender: None,
                warned_full: false,
            };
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
            warned_full: false,
        }
    }

    fn send(&mut self, shared: &Arc<Shared>, line: &str) {
        let Some(sender) = self.sender.as_ref() else {
            return;
        };
        match sender.try_send(line.to_owned()) {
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
mod tests {
    use super::*;

    /// A backup refused during a restart is tried at the next tick, not after
    /// another whole interval; an ordinary failure waits the interval out.
    #[test]
    fn a_restart_refusal_retries_the_automatic_backup_at_the_next_tick() {
        let now = Instant::now();
        let every = Duration::from_secs(6 * 60 * 60);
        assert!(!backup_due(
            now,
            every,
            false,
            now + Duration::from_secs(30)
        ));
        assert!(backup_due(now, every, false, now + every));
        assert!(backup_due(now, every, true, now + Duration::from_secs(30)));
    }

    /// A restore asked for while the game is stopped is done before the next start (the loop's
    /// head runs `apply_queued`), not left queued for some later restart.
    #[test]
    #[ignore = "daily"]
    fn a_queued_restore_is_done_before_the_next_start() {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-queued-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config = Config::default();
        let world = dir.join("world");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::write(world.join("level.dat"), b"before").unwrap();
        std::fs::write(dir.join("server.toml"), config::TEMPLATE).unwrap();
        let name = backup::file_name(std::time::SystemTime::now(), None).unwrap();
        backup::create(&dir, &config, &name).unwrap();
        std::fs::write(world.join("level.dat"), b"after").unwrap();
        let shared = Shared::new(&dir);
        *shared.restore.lock().unwrap() = Some((name, None));
        assert!(apply_queued(&shared, &dir, &config).is_none());
        assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), b"before");
        assert!(shared.restore.lock().unwrap().is_none(), "no longer queued");
        // Nothing queued: nothing done.
        std::fs::write(world.join("level.dat"), b"again").unwrap();
        assert!(apply_queued(&shared, &dir, &config).is_none());
        assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), b"again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chat_cannot_pass_for_the_games_own_stopping_line() {
        let stopping = |line: &str| {
            let m = info_message(line);
            m.starts_with("Stopping server") || m.starts_with("Stopping in ")
        };
        assert!(stopping("[12:00:00] [Server thread/INFO]: Stopping server"));
        assert!(stopping(
            "[12:00:00] [Server thread/INFO]: Stopping in 10 seconds"
        ));
        assert!(!stopping(
            "[12:00:00] [Server thread/INFO]: <Kim> /INFO]: Stopping server"
        ));
        assert!(!stopping(
            "[12:00:00] [Server thread/INFO]: [Kim: Stopping server]"
        ));
        assert!(is_done_message(info_message(
            "[12:00:00] [Server thread/INFO]: Done (2.1s)!"
        )));
        assert!(!is_done_message(info_message(
            "[12:00:00] [Server thread/INFO]: <Kim> Done (2.1s)!"
        )));
    }

    #[test]
    fn a_prune_that_rolled_back_still_lets_the_server_start() {
        let (dir, ow) = prune::tests::world("supervisor-rolled-back");
        // The kept entity record of r.2.0 can't be read: that region fails and rolls back.
        let entity = ow.join("entities/r.2.0.mca");
        let mut broken = std::fs::read(&entity).unwrap();
        broken[8192..8196].copy_from_slice(&u32::MAX.to_be_bytes());
        std::fs::write(&entity, &broken).unwrap();
        let terrain = std::fs::read(ow.join("region/r.2.0.mca")).unwrap();
        std::fs::write(dir.join("server.toml"), config::TEMPLATE).unwrap();
        let mut config = Config::load(&dir).unwrap();
        config.prune_chunks.mode = horizon_server_launch::prune::Mode::Delete;
        config.prune_chunks.spawn_radius = 4;
        let shared = Shared::with_install(&dir, None);
        prepare_world(&shared, &dir, &config).unwrap();
        assert_eq!(std::fs::read(ow.join("region/r.2.0.mca")).unwrap(), terrain);
        assert_eq!(std::fs::read(&entity).unwrap(), broken);
        assert!(!ow.join(".horizon-prune").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unrecoverable_prune_blocks_start_even_with_mode_off() {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-prune-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("server.toml"), config::TEMPLATE).unwrap();
        let config = Config::load(&dir).unwrap();
        assert_eq!(
            config.prune_chunks.mode,
            horizon_server_launch::prune::Mode::Off
        );
        let dimension = dir.join(&config.world.name);
        std::fs::create_dir_all(dimension.join("region")).unwrap();
        let pending = dimension.join(".horizon-prune");
        std::fs::create_dir_all(&pending).unwrap();
        std::fs::write(
            pending.join("journal.json"),
            br#"{"name":"r.2.0.mca","kinds":["region"]}"#,
        )
        .unwrap();
        let shared = Shared::with_install(&dir, None);
        let error = prepare_world(&shared, &dir, &config).unwrap_err();
        assert!(error.contains("world was not opened"), "{error}");
        assert!(pending.join("journal.json").is_file());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Exit classification: a shutdown asked for since a restart request wins
    /// over both restart paths; the exit-code restart needs no shutdown pending.
    #[test]
    fn exit_classification_lets_a_later_shutdown_win_over_a_restart() {
        let restart_code = Some(crate::engine::RESTART_EXIT_CODE);
        // (code, not_up, restart, shutdown, stopping) -> kind
        let cases = [
            ((Some(1), true, false, false, true), ExitKind::NotUp),
            ((Some(1), false, true, false, true), ExitKind::Restart),
            // The typed-stop-during-restart case: shutdown set, restart asked.
            ((Some(0), false, true, true, true), ExitKind::Stopped),
            (
                (restart_code, false, false, false, true),
                ExitKind::RestartByCode,
            ),
            ((restart_code, false, false, true, true), ExitKind::Stopped),
            ((restart_code, false, true, true, true), ExitKind::Stopped),
            ((Some(0), false, false, false, false), ExitKind::Stopped),
            ((Some(1), false, false, false, false), ExitKind::Crashed),
            ((None, false, false, false, false), ExitKind::Crashed),
        ];
        for ((code, not_up, restart, shutdown, stopping), want) in cases {
            assert_eq!(
                classify_exit(code, not_up, restart, shutdown, stopping),
                want,
                "code={code:?} not_up={not_up} restart={restart} shutdown={shutdown} stopping={stopping}"
            );
        }
    }

    #[test]
    fn conversion_journal_blocks_prepare_world_before_rewriting_server_toml() {
        for with_native_marker in [false, true] {
            let dir = std::env::temp_dir().join(format!(
                "horizon-server-convert-gate-{with_native_marker}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            // server.toml asks for a prune: a prepare_world that ran it would rewrite the mode to off.
            let toml_text = format!("{}\n[prune_chunks]\nmode = \"delete\"\n", config::TEMPLATE);
            std::fs::write(dir.join("server.toml"), &toml_text).unwrap();
            let config = Config::load(&dir).unwrap();
            assert_eq!(
                config.prune_chunks.mode,
                horizon_server_launch::prune::Mode::Delete
            );
            let world = dir.join(&config.world.name);
            std::fs::create_dir_all(&world).unwrap();
            if with_native_marker {
                std::fs::write(
                    world.join(horizon_platform::world::world_storage::NATIVE_LEVEL),
                    b"native",
                )
                .unwrap();
            }
            std::fs::write(
                world.join(horizon_platform::world::world_storage::CONVERT_JOURNAL),
                b"native\n",
            )
            .unwrap();
            let shared = Shared::with_install(&dir, None);
            let error = prepare_world(&shared, &dir, &config).unwrap_err();
            assert!(error.contains("re-run the conversion"), "{error}");
            assert!(error.contains("world was not opened"), "{error}");
            assert_eq!(
                std::fs::read_to_string(dir.join("server.toml")).unwrap(),
                toml_text,
                "prepare_world must refuse before rewriting server.toml"
            );
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn backoff_doubles_up_to_five_minutes() {
        let waits: Vec<u64> = (1..=8).map(|n| backoff(n).as_secs()).collect();
        assert_eq!(waits, [5, 10, 20, 40, 80, 160, 300, 300]);
    }

    /// An install with releases whose game exits with `code` on `--help`, and a server folder with a world.
    #[cfg(unix)]
    fn installed(name: &str, releases: &[(&str, i32)]) -> (Arc<Shared>, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("horizon-server-sw-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let root = {
            std::fs::create_dir_all(&root).unwrap();
            std::fs::canonicalize(&root).unwrap()
        };
        for (tag, code) in releases {
            let release = root.join("releases").join(tag);
            std::fs::create_dir_all(&release).unwrap();
            std::fs::write(release.join("horizon-server"), "").unwrap();
            let engine = release.join("horizon-engine");
            std::fs::write(&engine, format!("#!/bin/sh\nexit {code}\n")).unwrap();
            std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::os::unix::fs::symlink(
            root.join("releases").join(releases[0].0),
            root.join("current"),
        )
        .unwrap();
        let dir = root.join("server");
        std::fs::create_dir_all(dir.join("world")).unwrap();
        std::fs::write(dir.join("world/level.dat"), "before").unwrap();
        let install = launch::Install { root };
        (Shared::with_install(&dir, Some(install)), dir)
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn a_switch_backs_up_then_rolls_back_world_and_release() {
        let (shared, dir) = installed("rollback", &[("v1", 0), ("v2", 0)]);
        let install = shared.install.clone().unwrap();
        let config = Config::default();
        let watch = switch(&shared, &dir, &config, "v2", Duration::from_secs(60)).unwrap();
        assert_eq!((watch.from.as_str(), watch.to.as_str()), ("v1", "v2"));
        assert!(watch.backup.ends_with("-before-v2.zip"), "{}", watch.backup);
        assert!(dir.join(backup::DIR).join(&watch.backup).is_file());
        assert_eq!(install.current().as_deref(), Some("v2"));
        assert_eq!(
            shared.update.lock().unwrap().busy.as_deref(),
            Some("Starting the game on v2")
        );
        // The new game wrote to the world, then never came up.
        std::fs::write(dir.join("world/level.dat"), "after").unwrap();
        roll_back(
            &shared,
            &dir,
            &config,
            &watch,
            "the game stopped (exit status: 1)",
        );
        assert_eq!(install.current().as_deref(), Some("v1"));
        // `rollback` won't go to the release that failed.
        assert_eq!(install.previous(), None);
        assert_eq!(
            std::fs::read_to_string(dir.join("world/level.dat")).unwrap(),
            "before"
        );
        let update = shared.update.lock().unwrap();
        assert!(!update.ok && update.busy.is_none() && update.finished == 1);
        let last = update.last.as_deref().unwrap();
        assert!(
            last.starts_with("Rolled back to v1: v2 didn't come up (the game stopped (exit status: 1)); the world is back"),
            "{last}"
        );
        // The world the new game left is kept.
        let kept = last.rsplit_once("is in ").unwrap().1.trim_end_matches(')');
        assert_eq!(
            std::fs::read_to_string(Path::new(kept).join("level.dat")).unwrap(),
            "after"
        );
        std::fs::remove_dir_all(&install.root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn a_game_that_comes_up_ends_the_update_and_prunes_old_releases() {
        let (shared, dir) = installed("prune", &[("v1", 0), ("v2", 0), ("v3", 0)]);
        let install = shared.install.clone().unwrap();
        let mut config = Config::default();
        config.updates.keep = 0;
        let watch = switch(&shared, &dir, &config, "v3", Duration::from_secs(60)).unwrap();
        came_up(&shared, &watch);
        assert_eq!(install.current().as_deref(), Some("v3"));
        // The release before stays for `rollback`; the other one goes.
        assert_eq!(install.previous().as_deref(), Some("v1"));
        assert!(!install.release("v2").exists());
        let update = shared.update.lock().unwrap();
        assert!(update.ok && update.busy.is_none() && update.finished == 1);
        assert_eq!(
            update.last.as_deref(),
            Some("Now on v3 (was v1): the game is up. Deleted old releases: v2")
        );
        drop(update);
        std::fs::remove_dir_all(&install.root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn a_game_that_cant_load_is_never_switched_to() {
        let (shared, dir) = installed("unloadable", &[("v1", 0), ("v2", 127)]);
        let install = shared.install.clone().unwrap();
        assert!(
            switch(
                &shared,
                &dir,
                &Config::default(),
                "v2",
                Duration::from_secs(60)
            )
            .is_none()
        );
        assert_eq!(install.current().as_deref(), Some("v1"));
        let update = shared.update.lock().unwrap();
        assert!(!update.ok);
        assert!(
            update
                .last
                .as_deref()
                .unwrap()
                .starts_with("Stayed on v1: the game (")
        );
        std::fs::remove_dir_all(&install.root).unwrap();
    }

    #[test]
    fn up_means_this_process_passed_its_readiness_check() {
        let shared = Shared::with_install(Path::new("."), None);
        let set = |phase, pid: Option<u32>, sample: serde_json::Value| {
            let mut state = shared.state.lock().unwrap();
            (state.phase, state.engine_pid, state.sample) = (phase, pid, sample);
        };
        set(
            Phase::Starting,
            Some(7),
            json!({ "pid": 7, "game": { "tps": 20.0 } }),
        );
        assert!(!up(&shared));
        set(Phase::Running, Some(7), json!({ "pid": 7, "game": null }));
        // No AI has no status endpoint; Running is set only after Done for this process.
        assert!(up(&shared));
        // A running phase without a current process cannot satisfy an update check.
        set(
            Phase::Starting,
            Some(8),
            json!({ "pid": 7, "game": { "tps": 20.0 } }),
        );
        assert!(!up(&shared));
        set(
            Phase::Running,
            None,
            json!({ "pid": 8, "game": { "tps": 20.0 } }),
        );
        assert!(!up(&shared));
    }

    #[test]
    fn pump_waits_for_a_non_error_status_after_done() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
            sync::mpsc,
        };

        let dir =
            std::env::temp_dir().join(format!("horizon-server-readiness-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(
            launch::control_path(&dir),
            json!({ "port": port, "token": "t" }).to_string(),
        )
        .unwrap();

        let (error_tx, error_rx) = mpsc::channel();
        let (continue_tx, continue_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut first = listener.accept().unwrap().0;
            let mut reader = BufReader::new(first.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            first.write_all(b"{\"ok\":true}\n").unwrap();
            request.clear();
            reader.read_line(&mut request).unwrap();
            assert_eq!(request.trim(), "server-status");
            first
                .write_all(b"{\"error\":\"the dedicated server is still starting\"}\n")
                .unwrap();
            error_tx.send(()).unwrap();
            continue_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            drop(reader);
            drop(first);

            let mut second = listener.accept().unwrap().0;
            let mut reader = BufReader::new(second.try_clone().unwrap());
            request.clear();
            reader.read_line(&mut request).unwrap();
            second.write_all(b"{\"ok\":true}\n").unwrap();
            request.clear();
            reader.read_line(&mut request).unwrap();
            assert_eq!(request.trim(), "server-status");
            second.write_all(b"{\"tps\":20.0}\n").unwrap();
        });

        let shared = Shared::with_install(&dir, None);
        let pid = std::process::id();
        shared.state.lock().unwrap().engine_pid = Some(pid);
        pump(
            &shared,
            pid,
            std::io::Cursor::new(b"[12:00:00] [Server thread/INFO]: Done (2.1s)!\n".to_vec()),
            false,
        );
        error_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(shared.phase(), Phase::Starting);
        continue_tx.send(()).unwrap();

        let state = shared.state.lock().unwrap();
        let (state, timeout) = shared
            .event_added
            .wait_timeout_while(state, Duration::from_secs(3), |state| {
                state.phase != Phase::Running
            })
            .unwrap();
        assert!(
            !timeout.timed_out(),
            "the successful status reply marks ready"
        );
        assert_eq!(state.phase, Phase::Running);
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pump_does_not_mark_ready_after_a_seen_endpoint_disappears() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
            sync::mpsc,
        };

        let dir = std::env::temp_dir().join(format!(
            "horizon-server-lost-readiness-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let control_path = launch::control_path(&dir);
        std::fs::write(
            &control_path,
            json!({ "port": port, "token": "t" }).to_string(),
        )
        .unwrap();

        let (error_tx, error_rx) = mpsc::channel();
        let (close_tx, close_rx) = mpsc::channel();
        let (closed_tx, closed_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            stream.write_all(b"{\"ok\":true}\n").unwrap();
            request.clear();
            reader.read_line(&mut request).unwrap();
            assert_eq!(request.trim(), "server-status");
            stream
                .write_all(b"{\"error\":\"the dedicated server is still starting\"}\n")
                .unwrap();
            error_tx.send(()).unwrap();
            close_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            drop(reader);
            drop(stream);
            drop(listener);
            closed_tx.send(()).unwrap();
        });

        let shared = Shared::with_install(&dir, None);
        let pid = std::process::id();
        shared.state.lock().unwrap().engine_pid = Some(pid);
        pump(
            &shared,
            pid,
            std::io::Cursor::new(b"[12:00:00] [Server thread/INFO]: Done (2.1s)!\n".to_vec()),
            false,
        );
        error_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(shared.phase(), Phase::Starting);

        close_tx.send(()).unwrap();
        closed_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        std::fs::remove_file(control_path).unwrap();

        let state = shared.state.lock().unwrap();
        let (state, timeout) = shared
            .event_added
            .wait_timeout_while(state, Duration::from_millis(800), |state| {
                state.phase == Phase::Starting
            })
            .unwrap();
        assert!(
            timeout.timed_out(),
            "lost endpoint must not mark the game ready"
        );
        assert_eq!(state.phase, Phase::Starting);
        drop(state);

        shared.state.lock().unwrap().phase = Phase::Stopping;
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pump_accepts_done_when_no_control_endpoint_exists() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-no-control-readiness-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        let shared = Shared::with_install(&dir, None);
        let pid = std::process::id();
        shared.state.lock().unwrap().engine_pid = Some(pid);
        pump(
            &shared,
            pid,
            std::io::Cursor::new(b"[12:00:00] [Server thread/INFO]: Done (2.1s)!\n".to_vec()),
            false,
        );
        let state = shared.state.lock().unwrap();
        let (state, timeout) = shared
            .event_added
            .wait_timeout_while(state, Duration::from_secs(3), |state| {
                state.phase != Phase::Running
            })
            .unwrap();
        assert!(
            !timeout.timed_out(),
            "Done without a control endpoint is ready"
        );
        assert_eq!(state.phase, Phase::Running);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pump_keeps_reading_after_a_line_that_is_not_utf8() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-pump-non-utf8-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shared = Shared::with_install(&dir, None);
        pump(
            &shared,
            std::process::id(),
            std::io::Cursor::new(b"a\n\xff\xfe\nb\r\nc".to_vec()),
            true,
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        let lines = loop {
            let (_, lines) = shared.log.lock().unwrap().since(0);
            if lines.len() >= 4 || Instant::now() > deadline {
                break lines;
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(lines, ["a", "\u{FFFD}\u{FFFD}", "b", "c"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A control-endpoint stub for `dir`: the first `server-status` is answered with the startup
    /// stub's error (the game is between `Done` and its first tick), then the gate channel captures
    /// the stub until the test lets it go, after which each further connection gets the next of
    /// `later_replies` to its `server-status`. Returns the channel told once the error went out,
    /// the gate to send on, and the stub thread.
    fn startup_stub(
        dir: &Path,
        later_replies: &'static [&'static str],
    ) -> (mpsc::Receiver<()>, mpsc::Sender<()>, thread::JoinHandle<()>) {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };

        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(
            launch::control_path(dir),
            json!({ "port": port, "token": "t" }).to_string(),
        )
        .unwrap();
        let (error_tx, error_rx) = mpsc::channel();
        let (gate_tx, gate_rx) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut first = listener.accept().unwrap().0;
            {
                let mut reader = BufReader::new(first.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                first.write_all(b"{\"ok\":true}\n").unwrap();
                request.clear();
                reader.read_line(&mut request).unwrap();
                assert_eq!(request.trim(), "server-status");
                first
                    .write_all(b"{\"error\":\"the dedicated server is still starting\"}\n")
                    .unwrap();
                error_tx.send(()).unwrap();
                gate_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            }
            drop(first);
            for reply in later_replies {
                let mut stream = listener.accept().unwrap().0;
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                stream.write_all(b"{\"ok\":true}\n").unwrap();
                request.clear();
                reader.read_line(&mut request).unwrap();
                assert_eq!(request.trim(), "server-status");
                stream.write_all(format!("{reply}\n").as_bytes()).unwrap();
                drop(reader);
                drop(stream);
            }
        });
        (error_rx, gate_tx, server)
    }

    /// A management dispatch sent after `Done` but while the control endpoint still answers with
    /// the startup stub's error: it waits (as vanilla's `submit(...).join()` does), the phase stays
    /// `Starting` and no `server/started` goes out, then the first real answer flips the phase,
    /// sends `server/started` and lets the dispatch answer from the game.
    #[test]
    fn dispatch_after_done_waits_for_readiness_then_answers() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-dispatch-wait-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = Shared::with_install(&dir, None);
        let note_rx = crate::management::test_outbox(&shared);
        let pid = std::process::id();
        shared.state.lock().unwrap().engine_pid = Some(pid);
        // The probe's retry, then the dispatch's `players` (`server-status`).
        let (error_rx, gate_tx, server) =
            startup_stub(&dir, &["{\"tps\":20.0}", "{\"players\":[]}"]);
        pump(
            &shared,
            pid,
            std::io::Cursor::new(b"[12:00:00] [Server thread/INFO]: Done (2.1s)!\n".to_vec()),
            false,
        );
        error_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(shared.phase(), Phase::Starting);
        assert!(shared.state.lock().unwrap().done_seen);
        assert!(
            note_rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "`server/started` waits for readiness, not just `Done`"
        );

        let (reply_tx, reply_rx) = mpsc::channel();
        let dispatch_shared = shared.clone();
        let dispatch = thread::spawn(move || {
            let reply = crate::management::receive(
                &dispatch_shared,
                1,
                r#"{"jsonrpc":"2.0","id":1,"method":"minecraft:players"}"#,
            );
            let _ = reply_tx.send(reply);
        });
        assert!(
            reply_rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "the dispatch waits instead of failing from the startup stub"
        );

        gate_tx.send(()).unwrap();
        assert_eq!(
            note_rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            r#"{"jsonrpc":"2.0","method":"minecraft:notification/server/started"}"#
        );
        let reply = reply_rx
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(reply["result"], json!([]));
        assert_eq!(shared.phase(), Phase::Running);
        dispatch.join().unwrap();
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same post-`Done` dispatch, but the run ends before the endpoint ever answers (the
    /// initial save failed): the waiter wakes with the pre-initialization refusal, the phase never
    /// reaches `Running` and `server/started` is never sent.
    #[test]
    fn dispatch_after_done_fails_when_the_run_ends_before_readiness() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-dispatch-crash-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = Shared::with_install(&dir, None);
        let note_rx = crate::management::test_outbox(&shared);
        let pid = std::process::id();
        shared.state.lock().unwrap().engine_pid = Some(pid);
        let (error_rx, gate_tx, server) = startup_stub(&dir, &[]);
        pump(
            &shared,
            pid,
            std::io::Cursor::new(b"[12:00:00] [Server thread/INFO]: Done (2.1s)!\n".to_vec()),
            false,
        );
        error_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(shared.phase(), Phase::Starting);
        assert!(shared.state.lock().unwrap().done_seen);

        let (reply_tx, reply_rx) = mpsc::channel();
        let dispatch_shared = shared.clone();
        let dispatch = thread::spawn(move || {
            let reply = crate::management::receive(
                &dispatch_shared,
                1,
                r#"{"jsonrpc":"2.0","id":1,"method":"minecraft:players"}"#,
            );
            let _ = reply_tx.send(reply);
        });
        assert!(
            reply_rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "the dispatch is waiting out the startup window"
        );

        // What the supervisor does after a crash, before the restart backoff.
        shared.set_phase(Phase::Restarting);
        let reply = reply_rx
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            reply["error"]["data"],
            "Method cannot be dispatched pre server initialization: minecraft:players"
        );
        assert_ne!(shared.phase(), Phase::Running);
        assert!(
            note_rx.recv_timeout(Duration::from_millis(300)).is_err(),
            "`server/started` is never sent for a run that never came up"
        );
        gate_tx.send(()).unwrap();
        dispatch.join().unwrap();
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stand-in for the game: a shell script, its stdin and output piped as the engine's are.
    #[cfg(unix)]
    fn game(script: &str) -> Child {
        use std::process::{Command, Stdio};
        Command::new("sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    #[test]
    fn refusing_a_restart_cancels_the_queued_restore_and_finishes_the_update() {
        let dir =
            std::env::temp_dir().join(format!("horizon-refused-restart-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::FILE), "[server]\nport = 'bad'\n").unwrap();
        let shared = Shared::with_install(&dir, None);
        *shared.restore.lock().unwrap() = Some(("backup.zip".into(), None));
        {
            let mut update = shared.update.lock().unwrap();
            update.busy = Some("Restarting".into());
            update.pending = Some(("v2".into(), Duration::from_secs(30)));
        }
        shared.restart.store(true, Ordering::SeqCst);
        assert!(!take_restart(&shared));
        assert!(shared.restore.lock().unwrap().is_none());
        let update = shared.update.lock().unwrap();
        assert!(update.pending.is_none() && update.busy.is_none());
        assert!(!update.ok);
        assert_eq!(update.finished, 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn invalid_config_refuses_console_and_requested_restarts_before_stopping_the_game() {
        let dir =
            std::env::temp_dir().join(format!("horizon-restart-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("server.toml"), "[server]\nport = 'bad'\n").unwrap();
        let shared = Shared::with_install(&dir, None);
        let (sender, console) = mpsc::channel();
        sender.send("/restart".to_owned()).unwrap();
        sender.send("list".to_owned()).unwrap();
        shared.restart.store(true, Ordering::SeqCst);
        // The game should receive the next command immediately and exit normally.
        let mut child = game(r#"read line && [ "$line" = list ]"#);
        let exit = supervise(&shared, &mut child, &console, &mut None);
        assert!(matches!(exit, Exit::Stopped));
        assert!(child.wait().unwrap().success());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn panel_force_stop_reaps_an_unresponsive_engine() {
        let shared = Shared::with_install(Path::new("."), None);
        let mut child = game("exec sleep 30");
        let (sender, console) = mpsc::channel();
        sender.send("horizon:force-stop".to_string()).unwrap();
        let start = Instant::now();
        assert!(matches!(
            supervise(&shared, &mut child, &console, &mut None),
            Exit::Stopped
        ));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(child.try_wait().unwrap().is_some());
        assert!(shared.shutdown.load(Ordering::SeqCst));
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn panel_force_stop_reaps_an_unresponsive_engine_with_a_full_stdin_pipe() {
        let shared = Shared::with_install(Path::new("."), None);
        let mut child = game("exec sleep 30");
        let (sender, console) = mpsc::channel();
        // `sleep` never reads stdin. Fill the pipe and the writer's queue before asking for a
        // force-stop: the supervise loop must reach it without waiting on a full pipe.
        for _ in 0..200 {
            sender.send("x".repeat(4096)).unwrap();
        }
        sender.send("horizon:force-stop".to_string()).unwrap();
        let start = Instant::now();
        assert!(matches!(
            supervise(&shared, &mut child, &console, &mut None),
            Exit::Stopped
        ));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(child.try_wait().unwrap().is_some());
    }

    #[cfg(unix)]
    /// What the supervisor does once the game has stopped, on another thread: `false` when it ends, `true`
    /// when it starts the game again; nothing comes while it waits.
    fn after_stop(shared: &Arc<Shared>) -> mpsc::Receiver<bool> {
        let (console, lines) = mpsc::channel::<String>();
        let (done, ended) = mpsc::channel();
        let shared = shared.clone();
        thread::spawn(move || {
            let _console = console;
            let _ = done.send(wait_stopped(&shared, &lines));
        });
        ended
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn a_management_stop_ends_the_supervisor_and_a_stop_in_game_keeps_it() {
        let dir = std::env::temp_dir().join(format!("horizon-server-stop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (_console, console) = mpsc::channel();
        let stop = |shared: &Shared| {
            let answer =
                crate::management_methods::call(shared, 1, "server/stop", &serde_json::Value::Null);
            assert_eq!(answer.ok(), Some(json!(true)));
        };

        // vanilla's `server/stop`: the game saves and stops, then the process exits.
        let shared = Shared::with_install(&dir, None);
        let mut child = game("read line && [ \"$line\" = stop ]");
        let asked = {
            let shared = shared.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(100));
                stop(&shared);
            })
        };
        let exit = supervise(&shared, &mut child, &console, &mut None);
        asked.join().unwrap();
        assert!(matches!(exit, Exit::Stopped));
        let ended = after_stop(&shared);
        assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Ok(false));

        // A game that stopped by itself (`stop` in game, through RCON) leaves the supervisor and its API up
        // (#8245) until a stop or a start comes.
        let shared = Shared::with_install(&dir, None);
        let mut child = game("exit 0");
        let exit = supervise(&shared, &mut child, &console, &mut None);
        assert!(matches!(exit, Exit::Stopped));
        let ended = after_stop(&shared);
        assert!(ended.recv_timeout(Duration::from_millis(300)).is_err());
        stop(&shared);
        assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Ok(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "daily"]
    fn the_restart_exit_code_starts_the_game_again_and_others_do_not() {
        let dir = std::env::temp_dir().join(format!("horizon-server-exit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (_console, console) = mpsc::channel();
        let run = |script: &str| {
            let shared = Shared::with_install(&dir, None);
            let mut child = game(script);
            (supervise(&shared, &mut child, &console, &mut None), shared)
        };
        let (exit, shared) = run(&format!("exit {}", engine::RESTART_EXIT_CODE));
        assert!(matches!(exit, Exit::Restart));
        assert_eq!(shared.state.lock().unwrap().phase, Phase::Restarting);
        assert!(matches!(run("exit 0").0, Exit::Stopped));
        assert!(matches!(run("exit 1").0, Exit::Crashed(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_supervisor_per_folder() {
        let dir = std::env::temp_dir().join(format!("horizon-server-lock-{}", std::process::id()));
        let first = lock(&dir).unwrap();
        assert!(lock(&dir).unwrap_err().contains("already running"));
        drop(first);
        retried(|| lock(&dir)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
