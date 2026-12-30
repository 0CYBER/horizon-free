//! The control API (docs/server.md, section 8): HTTP and JSON on 127.0.0.1, with a random token in
//! `.horizon/api.json` that only the server's own user can read. The CLI manages a running server through
//! it, and so does the web panel. The admin endpoints (players, moderation, text metrics) are in admin.rs.
//!
//! Its routes are [`ROUTES`], listed in docs/api/server-reference.md.

use crate::{
    admin::{self, Action},
    backup, engine,
    http::{self, Request, Response},
    management_tls, panel, settings, update,
};
use horizon_server_launch::{Install, config::Config};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::Write,
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const ENDPOINT: &str = ".horizon/api.json";
/// Environment variable overriding `[api] tls_keystore_password`.
pub const TLS_PASSWORD_VARIABLE: &str = "HORIZON_API_TLS_KEYSTORE_PASSWORD";
/// Where a self-signed control API keystore goes, relative to the server's folder.
pub const GENERATED_KEYSTORE: &str = ".horizon/api-keystore.p12";
/// The generated keystore's password, readable only by the server's own user.
pub const GENERATED_KEYSTORE_PASSWORD: &str = ".horizon/api-keystore-password";
/// The log lines kept for `logs` and the panel's console.
const LOG_LINES: usize = 2000;
/// The samples kept for the panel's graphs: 10 minutes, one a second.
const METRICS: usize = 600;

/// One endpoint of the control API: what the reference (docs/api/server-reference.md) says about it.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "only the reference reads all of it")
)]
pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
    /// The JSON body or query it takes, "" for none.
    pub takes: &'static str,
    /// The JSON it answers with.
    pub answers: &'static str,
    pub what: &'static str,
}

/// Every endpoint `start` and [`route`] answer; a test checks the two agree.
pub const ROUTES: [Route; 32] = [
    Route {
        method: "GET",
        path: "/api/v1/status",
        takes: "",
        answers: "`phase`, `version`, `pid`, `uptime_seconds`, `engine_pid`, `engine_uptime_seconds`, `crashes`, `last_crash`, `sample` (TPS, MSPT, players, RAM, CPU), `update`",
        what: "How the server does",
    },
    Route {
        method: "GET",
        path: "/api/v1/metrics",
        takes: "`?since=T` (seconds since 1970)",
        answers: "`{\"samples\": [...]}`: one a second, the last 10 minutes",
        what: "The samples taken after T, for graphs",
    },
    Route {
        method: "GET",
        path: "/api/v1/logs",
        takes: "`?since=N`",
        answers: "`{\"next\": N, \"lines\": [...]}`",
        what: "The log lines after the Nth (the last 2000 are kept)",
    },
    Route {
        method: "GET",
        path: "/api/v1/events",
        takes: "`?since=N` (or `Last-Event-ID`), `?types=join,leave,kick,chat,chat_filtered,death,log,phase` (all by default; `chat_filtered` is still accepted but no longer sent: chat filtering is the chat_guard server mod's)",
        answers: "with `Accept: text/event-stream`, server-sent events as they happen (`id`, `event`: the type, `data`: JSON); otherwise `{\"next\": N, \"events\": [...]}`",
        what: "Log lines, the supervisor's phase, and the game's joins, leaves, kicks, chat and deaths (the last 2000 kept)",
    },
    Route {
        method: "POST",
        path: "/api/v1/command",
        takes: "`{\"line\": \"<one command>\"}`",
        answers: "the lines the command logged",
        what: "Run a console command on the running game",
    },
    Route {
        method: "POST",
        path: "/api/v1/stop",
        takes: "",
        answers: "`{\"ok\": true}`",
        what: "Stop the game and the supervisor",
    },
    Route {
        method: "POST",
        path: "/api/v1/start",
        takes: "",
        answers: "`{\"ok\": true}`",
        what: "Start the game while keeping the supervisor and API running",
    },
    Route {
        method: "POST",
        path: "/api/v1/restart",
        takes: "",
        answers: "`{\"ok\": true}`",
        what: "Restart the game",
    },
    Route {
        method: "GET",
        path: "/api/v1/backups",
        takes: "",
        answers: "`{\"backups\": [{\"name\", \"bytes\"}], \"path\": \"<folder>\"}`",
        what: "List the backups",
    },
    Route {
        method: "POST",
        path: "/api/v1/backups",
        takes: "`{\"name\": \"...\"}` (optional)",
        answers: "`{\"name\": \"<file>\", \"path\": \"<file path>\"}`",
        what: "Back up now (a running game saves first and stays up)",
    },
    Route {
        method: "DELETE",
        path: "/api/v1/backups",
        takes: "`?name=<file>` (the full name `backups` lists)",
        answers: "`{\"name\": \"<file>\"}`",
        what: "Delete a backup",
    },
    Route {
        method: "GET",
        path: "/api/v1/backups/download",
        takes: "`?name=<file>`",
        answers: "the zip",
        what: "Download a backup",
    },
    Route {
        method: "GET",
        path: "/api/v1/crash-reports",
        takes: "",
        answers: "`{\"reports\": [{\"name\", \"bytes\"}]}`, newest first (the `.txt` files in `crash-reports/`)",
        what: "List the game's crash reports",
    },
    Route {
        method: "GET",
        path: "/api/v1/crash-reports/read",
        takes: "`?name=<file>` (a name `crash-reports` lists)",
        answers: "the report's text (`text/plain`)",
        what: "Read one crash report",
    },
    Route {
        method: "POST",
        path: "/api/v1/restore",
        takes: "`{\"name\": \"<backup>\", \"dimension\": \"minecraft:the_nether\"}` (`name` must be a nonblank string; `dimension` is optional)",
        answers: "`{\"name\": \"<backup>\", \"dimension\": \"<id>\" or null}`; `400` if no backup name is given",
        what: "Restart the game with that backup's world, or only one dimension of it (what it replaces is kept in the backups folder)",
    },
    Route {
        method: "POST",
        path: "/api/v1/update",
        takes: "`{\"tag\": \"...\", \"timeout\": seconds}` (both optional)",
        answers: "`{\"ok\": true}`; `status` says how it went (`update`)",
        what: "Restart on that installed release, or download the newest first; goes back if the game isn't up within the timeout",
    },
    Route {
        method: "GET",
        path: "/api/v1/metrics/prometheus",
        takes: "",
        answers: "the latest sample as Prometheus text: `horizon_up`, `horizon_tps`, `horizon_mspt{stat}`, `horizon_players_online`, `horizon_memory_rss_bytes`, `horizon_loaded_chunks{dimension}` and `horizon_entities{dimension}` (players and block entities apart)...",
        what: "Metrics for a monitoring tool to scrape",
    },
    Route {
        method: "GET",
        path: "/api/v1/players",
        takes: "",
        answers: "`online` (name, uuid, address, ping_ms, dimension, position, op_level), `max_players`, `ops`, `whitelist` (`enabled`, `players`), `bans`, `ip_bans` (with reason, source, created, expires)",
        what: "Who is online, and vanilla's lists",
    },
    Route {
        method: "GET",
        path: "/api/v1/mods",
        takes: "",
        answers: "`mods` (id, version) from the running engine's LoadedMods inventory; `provenance` contains `engine` (found, target, base, horizon, hooks) and `native` (id, version, sha256) from the configured program's native-mods.json. 409 when the runtime inventory is unavailable",
        what: "The packages loaded by the running server, with build provenance separate",
    },
    Route {
        method: "POST",
        path: "/api/v1/players/kick",
        takes: "`{\"name\", \"reason\"}` (reason optional)",
        answers: "`{\"changed\": bool, \"output\": [...]}`: whether the list (or who is online) changed, and the console's lines",
        what: "Kick an online player",
    },
    Route {
        method: "POST",
        path: "/api/v1/players/ban",
        takes: "`{\"name\", \"reason\"}` (reason optional)",
        answers: "`{\"changed\": bool, \"output\": [...]}`: whether the list (or who is online) changed, and the console's lines",
        what: "Ban a player (kicked if online)",
    },
    Route {
        method: "POST",
        path: "/api/v1/players/pardon",
        takes: "`{\"name\"}`",
        answers: "`{\"changed\": bool, \"output\": [...]}`: whether the list (or who is online) changed, and the console's lines",
        what: "Lift a player's ban",
    },
    Route {
        method: "POST",
        path: "/api/v1/players/ban-ip",
        takes: "`{\"ip\", \"reason\"}`, or `{\"name\"}` of an online player",
        answers: "`{\"changed\": bool, \"output\": [...]}`: whether the list (or who is online) changed, and the console's lines",
        what: "Ban an address (its players are kicked)",
    },
    Route {
        method: "POST",
        path: "/api/v1/players/pardon-ip",
        takes: "`{\"ip\"}`",
        answers: "`{\"changed\": bool, \"output\": [...]}`: whether the list (or who is online) changed, and the console's lines",
        what: "Lift an address's ban",
    },
    Route {
        method: "POST",
        path: "/api/v1/players/op",
        takes: "`{\"name\"}`",
        answers: "`{\"changed\": bool, \"output\": [...]}`: whether the list (or who is online) changed, and the console's lines",
        what: "Make a player an operator (op-permission-level)",
    },
    Route {
        method: "POST",
        path: "/api/v1/players/deop",
        takes: "`{\"name\"}`",
        answers: "`{\"changed\": bool, \"output\": [...]}`: whether the list (or who is online) changed, and the console's lines",
        what: "Make a player no longer an operator",
    },
    Route {
        method: "POST",
        path: "/api/v1/whitelist",
        takes: "`{\"enabled\": bool}`",
        answers: "`{\"changed\": bool, \"output\": [...]}`: whether the list (or who is online) changed, and the console's lines",
        what: "Turn the whitelist on or off",
    },
    Route {
        method: "POST",
        path: "/api/v1/whitelist/add",
        takes: "`{\"name\"}`",
        answers: "`{\"changed\": bool, \"output\": [...]}`: whether the list (or who is online) changed, and the console's lines",
        what: "Whitelist a player",
    },
    Route {
        method: "POST",
        path: "/api/v1/whitelist/remove",
        takes: "`{\"name\"}`",
        answers: "`{\"changed\": bool, \"output\": [...]}`: whether the list (or who is online) changed, and the console's lines",
        what: "Take a player off the whitelist (kicked if enforce-whitelist)",
    },
    Route {
        method: "GET",
        path: "/api/v1/config",
        takes: "",
        answers: "`{\"config\": {...}}`: server.toml's settings by section (`api.token`, `api.tls_keystore_password` and `launch.*` hidden)",
        what: "The settings",
    },
    Route {
        method: "PATCH",
        path: "/api/v1/config",
        takes: "`{\"changes\": {\"world.difficulty\": \"hard\", ...}}`",
        answers: "`saved`, `applied` (taken by the running game at once), `restart` (from the next start), `running`",
        what: "Change settings as `config set` does. Only the host can change `engine.*`, `launch.*`, `panel.*`, `api.*`, `mod_http.*`, RCON, query and management keys",
    },
    Route {
        method: "POST",
        path: "/api/v1/panel/login",
        takes: "",
        answers: "`{\"url\": \"...\"}`",
        what: "A one-time login link for the web panel (with the token only, not from the panel)",
    },
];

/// What the supervisor is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Starting,
    Running,
    /// The supervisor stays alive after the game stops so local management can edit its files.
    Stopped,
    Stopping,
    /// Stopping the game to start it again (`restart`), or waiting to after a crash.
    Restarting,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::Stopping => "stopping",
            Self::Restarting => "restarting",
        }
    }
}

pub struct State {
    pub phase: Phase,
    pub engine_pid: Option<u32>,
    pub engine_started: Option<Instant>,
    pub crashes: u32,
    pub last_crash: Option<String>,
    /// The current engine logged vanilla's `Done (...)` line but has not passed the readiness probe yet:
    /// it is inside the post-`Done` initial save / startup-control handover, answering only the startup
    /// stub. Management dispatch in this window waits for the phase to flip (management.rs); before
    /// `Done` it is refused at once. Set by the supervisor's log pump, cleared on every phase change.
    pub done_seen: bool,
    /// The latest sample (`sample`): the game's status, RAM and CPU.
    pub sample: Value,
}

/// The log, numbered from the first line since the supervisor started.
#[derive(Default)]
pub struct Log {
    lines: VecDeque<String>,
    first: u64,
}

impl Log {
    pub fn push(&mut self, line: String) {
        if self.lines.len() == LOG_LINES {
            self.lines.pop_front();
            self.first += 1;
        }
        self.lines.push_back(line);
    }
    /// The lines after the `since`th, and the number to ask from next. The numbers begin again when
    /// horizon-server restarts, so one that wasn't given out yet is from before: all are new.
    pub fn since(&self, since: u64) -> (u64, Vec<String>) {
        let next = self.first + self.lines.len() as u64;
        let since = if since > next { 0 } else { since };
        let skip = since.saturating_sub(self.first) as usize;
        (next, self.lines.iter().skip(skip).cloned().collect())
    }
}

/// How long a game started on another release has to come up before the switch is undone.
pub const UPDATE_TIMEOUT: Duration = Duration::from_secs(300);
/// The longest a new release may take to come up: a day.
pub const MAX_UPDATE_TIMEOUT: Duration = Duration::from_secs(24 * 3600);

/// Updates and rollbacks (update.rs): what the check found, what is under way, how the last one ended.
#[derive(Default)]
pub struct Updates {
    /// A release newer than the one in use, from the last check.
    pub available: Option<String>,
    /// What is happening now, or nothing.
    pub busy: Option<String>,
    /// How the last update or rollback ended, and whether it went well.
    pub last: Option<String>,
    pub ok: bool,
    /// Counts the updates that ended, so a client can wait for the one it asked for.
    pub finished: u64,
    /// The release to restart the game on, and how long it has to come up.
    pub pending: Option<(String, Duration)>,
}

/// What the supervisor and the API threads share.
/// Where players connect, decided once when the supervisor starts: the proxy's
/// listener or the game's own address. A pending `server.toml` edit is applied
/// by a restart, so it must not be advertised before that.
#[derive(Clone, Debug)]
pub struct Hosting {
    /// `[server] bind`; empty means every address.
    pub ip: String,
    pub port: u16,
}

/// A restore accepted before it runs: the backup name, its dimension, and the checked backup folder
/// chosen at acceptance so a later path setting cannot retarget it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRestore {
    pub name: String,
    pub dimension: Option<String>,
    pub backups: PathBuf,
}

/// A backup just made and the configuration/folder that made it (for pruning the same folder).
#[derive(Clone, Debug)]
pub(crate) struct MadeBackup {
    pub path: PathBuf,
    pub config: Config,
}

pub struct Shared {
    pub dir: PathBuf,
    pub state: Mutex<State>,
    pub log: Mutex<Log>,
    pub stop: AtomicBool,
    pub restart: AtomicBool,
    /// Stop the supervisor after the engine exits; a game-issued stop leaves the API available.
    pub shutdown: AtomicBool,
    /// The backup selected for the next start (`restore`).
    pub restore: Mutex<Option<PendingRestore>>,
    /// Held while a backup is written: one at a time.
    pub backing_up: Mutex<()>,
    pub started: Instant,
    /// The last samples, oldest first, for the panel's graphs.
    pub metrics: Mutex<VecDeque<Value>>,
    /// The panel's address, login links and sessions.
    pub panel: Mutex<panel::Auth>,
    /// The installer's folder this program runs from (none for a build of your own: no updates).
    pub install: Option<Install>,
    pub update: Mutex<Updates>,
    /// The event stream's events (events.rs), and the streams' wake-up.
    pub events: Mutex<crate::events::Events>,
    pub event_added: std::sync::Condvar,
    /// Woken whenever `state.phase` changes (and notified by `set_phase` / `mark_running`), so a
    /// management dispatch waiting out the post-`Done` startup window proceeds the moment the game
    /// is ready instead of polling. Guarded by `state`.
    pub phase_changed: std::sync::Condvar,
    /// The management protocol's connections, which its notifications go to (management.rs).
    pub management: crate::management::Clients,
    /// `[proxy]`'s listener, when it is on (proxy/mod.rs).
    pub proxy: Mutex<Option<crate::proxy::Proxy>>,
    /// The address players connect to, once the supervisor starts it.
    pub hosting: Mutex<Option<Hosting>>,
    /// The thread that runs the supervise loop, for [`Self::wake`].
    pub supervisor: OnceLock<std::thread::Thread>,
}

impl Shared {
    pub fn new(dir: &Path) -> Arc<Self> {
        Self::with_install(dir, Install::find())
    }

    pub fn with_install(dir: &Path, install: Option<Install>) -> Arc<Self> {
        Arc::new(Self {
            dir: dir.to_owned(),
            state: Mutex::new(State {
                phase: Phase::Starting,
                engine_pid: None,
                engine_started: None,
                crashes: 0,
                last_crash: None,
                done_seen: false,
                sample: Value::Null,
            }),
            log: Mutex::new(Log::default()),
            stop: AtomicBool::new(false),
            restart: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            restore: Mutex::new(None),
            backing_up: Mutex::new(()),
            started: Instant::now(),
            metrics: Mutex::new(VecDeque::new()),
            panel: Mutex::new(panel::Auth::default()),
            install,
            update: Mutex::new(Updates::default()),
            events: Mutex::default(),
            event_added: std::sync::Condvar::new(),
            phase_changed: std::sync::Condvar::new(),
            management: crate::management::Clients::default(),
            proxy: Mutex::new(None),
            hosting: Mutex::new(None),
            supervisor: OnceLock::new(),
        })
    }

    /// Cuts the supervise loop's wait short: something it looks after has changed.
    pub fn wake(&self) {
        if let Some(thread) = self.supervisor.get() {
            thread.unpark();
        }
    }

    /// What `[proxy]` is told as the game starts, stops and ends (proxy/mod.rs); nothing when it is off.
    pub fn proxy(&self, tell: impl FnOnce(&crate::proxy::Proxy)) {
        if let Some(proxy) = self.proxy.lock().unwrap().as_ref() {
            tell(proxy);
        }
    }

    /// Ends an update or rollback: its outcome, in the log and in `status`.
    pub fn finish_update(&self, ok: bool, message: String) {
        {
            let mut update = self.update.lock().unwrap();
            update.busy = None;
            update.ok = ok;
            update.finished += 1;
            if ok {
                update.available = None;
            }
            update.last = Some(message.clone());
        }
        crate::supervisor::note(self, if ok { "INFO" } else { "ERROR" }, &message);
    }

    /// The running supervisor can predate the engine on disk. Check the
    /// configuration with the parser that will have to start the next game.
    pub fn check_restart(&self) -> Result<(), String> {
        Config::load(&self.dir)
            .map(|_| ())
            .map_err(|error| format!("Restart refused: {error}"))
    }

    /// Asks for a restart on the installed release `tag` (the supervisor switches when the game stops).
    fn switch_to(&self, tag: String, timeout: Duration) {
        let mut update = self.update.lock().unwrap();
        update.busy = Some(format!("Restarting the game on {tag}"));
        update.pending = Some((tag, timeout));
        self.restart.store(true, Ordering::SeqCst);
        self.wake();
    }

    /// `POST /api/v1/update`: switches to `tag`, or downloads the newest release first.
    fn start_update(
        self: &Arc<Self>,
        tag: Option<String>,
        timeout: Duration,
    ) -> Result<(), String> {
        let install = self.install.clone().ok_or(
            "this horizon-server wasn't installed by install.sh or install.ps1: no updates",
        )?;
        {
            let mut update = self.update.lock().unwrap();
            if let Some(busy) = &update.busy {
                return Err(format!("an update is under way: {busy}"));
            }
            update.busy = Some("Looking for the newest release".into());
        }
        if let Some(tag) = tag {
            // A plain release name, as `update::unpack` requires: ".." is a folder without a slash, and
            // would point `current` at the install's root.
            // On Windows `releases\C:` joins to the drive-relative path `C:`, so a tag with a colon
            // is refused too, and it must be exactly one normal path component.
            let mut parts = std::path::Path::new(&tag).components();
            let plain = !tag.starts_with('.')
                && !tag.contains(['/', '\\', ':'])
                && matches!(parts.next(), Some(std::path::Component::Normal(_)))
                && parts.next().is_none();
            if !plain || !install.release(&tag).is_dir() {
                self.update.lock().unwrap().busy = None;
                return Err(format!(
                    "{tag} isn't installed (`horizon-server update` downloads it)"
                ));
            }
            self.switch_to(tag, timeout);
            return Ok(());
        }
        let shared = self.clone();
        std::thread::Builder::new()
            .name("update".into())
            .spawn(move || {
                let fetched = (|| {
                    let current = install.current().unwrap_or_default();
                    let release = update::release(&install, None)?;
                    if !update::update_available(&release.tag, &current) {
                        return Ok(None);
                    }
                    shared.update.lock().unwrap().busy =
                        Some(format!("Downloading {} ({})", release.tag, release.asset));
                    let archive = update::download(&install, &release)?;
                    let unpacked = update::unpack(&install, &archive, &release.tag);
                    let _ = std::fs::remove_file(&archive);
                    unpacked.map(|_| Some(release.tag))
                })();
                match fetched {
                    Ok(Some(tag)) => shared.switch_to(tag, timeout),
                    Ok(None) => shared.finish_update(true, "Already on the newest release".into()),
                    Err(e) => shared.finish_update(false, format!("Not updated: {e}")),
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    /// Keeps one sample for the graphs.
    pub fn record(&self, sample: Value) {
        let mut metrics = self.metrics.lock().unwrap();
        if metrics.len() == METRICS {
            metrics.pop_front();
        }
        metrics.push_back(sample);
    }
    pub fn set_phase(&self, phase: Phase) {
        {
            let mut state = self.state.lock().unwrap();
            state.phase = phase;
            // A new startup (or leaving `Starting`) starts a run that has not logged `Done` yet.
            state.done_seen = false;
        }
        self.emit("phase", json!({ "phase": phase.name() }));
        self.phase_changed.notify_all();
    }
    /// The engine `pid` logged `Done (...)`: the back half of startup (the initial save, then the
    /// startup-control handover) is still ahead of it, so a management dispatch from here waits for
    /// readiness instead of failing pre-initialization (management.rs).
    pub fn note_done_seen(&self, pid: u32) {
        let mut state = self.state.lock().unwrap();
        if state.engine_pid == Some(pid) && state.phase == Phase::Starting {
            state.done_seen = true;
        }
    }
    pub(crate) fn phase(&self) -> Phase {
        self.state.lock().unwrap().phase
    }
    /// Stops the game and then the supervisor itself (`POST /api/v1/stop`, the management `server/stop`): the
    /// process exits, as vanilla's does. Only a `stop` that reaches the game some other way leaves the supervisor
    /// in [`Phase::Stopped`].
    pub fn shut_down(&self) {
        // `stop` first: whoever sees `shutdown` without it knows the request was already taken.
        self.stop.store(true, Ordering::SeqCst);
        self.shutdown.store(true, Ordering::SeqCst);
        self.wake();
    }

    /// For a live Anvil backup, the game saves everything and pauses autosaving.
    #[cfg(test)]
    pub fn back_up(&self, file_name: &str) -> Result<PathBuf, String> {
        self.back_up_with_config(file_name).map(|made| made.path)
    }

    /// [`Self::back_up`] returning the configuration that chose the folder, so the caller can prune
    /// exactly the folder that received the backup even if the setting changed meanwhile.
    pub(crate) fn back_up_with_config(&self, file_name: &str) -> Result<MadeBackup, String> {
        let _one = self.backing_up.lock().unwrap();
        let config = Config::load(&self.dir)?;
        let world = self.dir.join(&config.world.name);
        let phase = self.phase();
        let path = if phase == Phase::Stopped {
            backup::create(&self.dir, &config, file_name)?
        } else {
            if horizon_platform::world::world_storage::is_native(&world) {
                return Err(
                    "Native Horizon worlds can only be backed up with the server stopped".into(),
                );
            }
            let mut game = match phase {
                Phase::Running => Some(
                    engine::Control::connect(&self.dir)
                        .map_err(|e| format!("the game didn't answer: {e}"))?,
                ),
                // Between game runs nothing writes the world. A restart is not between
                // them yet: the old game is still saving until its process ends.
                Phase::Restarting if self.state.lock().unwrap().engine_pid.is_some() => {
                    return Err(RESTARTING.into());
                }
                Phase::Stopped | Phase::Restarting => None,
                Phase::Starting | Phase::Stopping => {
                    return Err("the game is starting or stopping: try again in a moment".into());
                }
            };
            if let Some(game) = game.as_mut() {
                let saved = game
                    .ask("console save-off")
                    .and_then(reject_control_error)
                    .and_then(|_| {
                        // A big world's flush can take longer than an ordinary reply.
                        game.set_reply_timeout(FLUSH_TIMEOUT)?;
                        let flushed = game
                            .ask("console save-all flush")
                            .and_then(reject_control_error);
                        let _ = game.set_reply_timeout(engine::REPLY_TIMEOUT);
                        flushed
                    });
                if let Err(e) = saved {
                    // Saving may be off already (a save-off whose reply was lost counts): it goes back
                    // on, or the game would run without autosaving until the next backup.
                    save_on(&self.dir, None);
                    return Err(format!("the game didn't save: {e}"));
                }
                let result = backup::create_live_anvil(&self.dir, &config, file_name);
                save_on(&self.dir, Some(game));
                result?
            } else {
                backup::create(&self.dir, &config, file_name)?
            }
        };
        Ok(MadeBackup { path, config })
    }
}

/// What `back_up` says while a restart still has the old game saving: the
/// automatic backup tries again at its next tick instead of the next interval.
pub(crate) const RESTARTING: &str = "the game is restarting: try again in a moment";

/// A JSON error is a reply, but it does not mean the requested save command ran.
fn reject_control_error(reply: Value) -> std::io::Result<Value> {
    if let Some(error) = reply.get("error").filter(|error| !error.is_null()) {
        let message = error
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| error.to_string());
        return Err(std::io::Error::other(message));
    }
    Ok(reply)
}

/// How long a backup waits for the game's `save-all flush`.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(300);

/// Saving back on after a backup: over `game` when it is still in step, else (or when that
/// fails) over a connection of its own, since a reply that timed out leaves the old one out of
/// step.
fn save_on(dir: &std::path::Path, game: Option<&mut engine::Control>) {
    let sent = game.is_some_and(|g| g.ask("console save-on").is_ok());
    if !sent {
        let _ = engine::Control::connect(dir).and_then(|mut g| g.ask("console save-on"));
    }
}

fn status(shared: &Shared) -> Value {
    let state = shared.state.lock().unwrap();
    json!({
        "phase": state.phase.name(),
        "version": crate::VERSION,
        "pid": std::process::id(),
        "uptime_seconds": shared.started.elapsed().as_secs(),
        "engine_pid": state.engine_pid,
        "engine_uptime_seconds": state.engine_started.map(|t| t.elapsed().as_secs()),
        "crashes": state.crashes,
        "last_crash": state.last_crash,
        "sample": state.sample,
        "update": updates(shared),
    })
}

fn updates(shared: &Shared) -> Value {
    let Some(install) = &shared.install else {
        return Value::Null;
    };
    let update = shared.update.lock().unwrap();
    json!({
        "installed": install.current(),
        "previous": install.previous(),
        "available": update.available,
        "busy": update.busy,
        "last": update.last,
        "ok": update.ok,
        "finished": update.finished,
    })
}

/// A random token: 128 bits from the OS's random generator, as 32 hex digits.
pub fn random_token() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS random generator");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn same_token(a: &str, b: &str) -> bool {
    // Digests of a fixed length: not even the token's length shows in the time taken.
    use sha2::{Digest, Sha256};
    let (x, y) = (Sha256::digest(a.as_bytes()), Sha256::digest(b.as_bytes()));
    x.iter().zip(y.iter()).fold(0u8, |d, (p, q)| d | (p ^ q)) == 0
}

/// Writes a file only its owner can read: through a private temporary file renamed over it
/// (`horizon_platform::server_files::private_file`), so an older, wider-readable file never keeps the token.
pub use horizon_platform::server_files::private_file::write_private;

/// Withdraw discovery before stopping the listener.
#[must_use]
pub struct Endpoint {
    path: PathBuf,
    _listener: http::Listener,
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn load_tls(
    dir: &Path,
    settings: &horizon_server_launch::config::Api,
    host: &str,
) -> Result<management_tls::Tls, String> {
    load_tls_with_env(dir, settings, host, |var| std::env::var(var).ok())
}

fn load_tls_with_env(
    dir: &Path,
    settings: &horizon_server_launch::config::Api,
    host: &str,
    env_var: impl FnOnce(&str) -> Option<String>,
) -> Result<management_tls::Tls, String> {
    let (keystore, password) = if !settings.tls_keystore.trim().is_empty() {
        (
            settings.tls_keystore.trim().to_owned(),
            env_var(TLS_PASSWORD_VARIABLE)
                .unwrap_or_else(|| settings.tls_keystore_password.clone()),
        )
    } else {
        let p12 = dir.join(GENERATED_KEYSTORE);
        let pw_file = dir.join(GENERATED_KEYSTORE_PASSWORD);
        let present = |p: &Path| std::fs::symlink_metadata(p).is_ok();
        if present(&p12) && !p12.is_file() {
            return Err(format!(
                "{GENERATED_KEYSTORE} exists but is not a regular file"
            ));
        }
        if present(&pw_file) && !pw_file.is_file() {
            return Err(format!(
                "{GENERATED_KEYSTORE_PASSWORD} exists but is not a regular file"
            ));
        }
        if p12.is_file() && pw_file.is_file() {
            let pw = std::fs::read_to_string(&pw_file)
                .map_err(|e| format!("{GENERATED_KEYSTORE_PASSWORD}: {e}"))?;
            (
                GENERATED_KEYSTORE.to_owned(),
                pw.trim_end_matches(['\r', '\n']).to_owned(),
            )
        } else if p12.is_file() {
            return Err(format!(
                "{GENERATED_KEYSTORE} exists without {GENERATED_KEYSTORE_PASSWORD}; \
                 remove {GENERATED_KEYSTORE} to regenerate it or configure api.tls_keystore"
            ));
        } else {
            let pw = management_tls::generate_at(dir, GENERATED_KEYSTORE, host)?;
            if let Err(e) = write_private(&pw_file, &pw) {
                let _ = std::fs::remove_file(&p12);
                return Err(format!("{GENERATED_KEYSTORE_PASSWORD}: {e}"));
            }
            (GENERATED_KEYSTORE.to_owned(), pw)
        }
    };
    management_tls::load(dir, &keystore, &password)
}

/// Starts the API where `[api]` says (a free port of 127.0.0.1 by default) and writes where it is, its
/// token (`[api] token`, or a random one), and when TLS is on, `tls: true` and its SHA-256 fingerprint.
pub fn start(shared: Arc<Shared>) -> Result<Endpoint, String> {
    let settings = Config::load(&shared.dir)?.api;
    let bind_address = settings.address()?;
    let tls = if settings.tls {
        Some(load_tls(
            &shared.dir,
            &settings,
            &bind_address.ip().to_string(),
        )?)
    } else {
        None
    };
    let listener = TcpListener::bind(bind_address).map_err(|e| format!("control API: {e}"))?;
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    let token = match settings.token.trim() {
        "" => random_token(),
        token => token.to_owned(),
    };
    if let Some(tls) = &tls {
        crate::supervisor::note(
            &shared,
            "INFO",
            &format!("Control API TLS certificate SHA-256: {}", tls.fingerprint),
        );
    }
    let path = shared.dir.join(ENDPOINT);
    let mut endpoint = json!({
        "address": address.to_string(),
        "token": token,
        "pid": std::process::id(),
    });
    if let Some(tls) = &tls {
        endpoint["tls"] = json!(true);
        endpoint["fingerprint"] = json!(tls.fingerprint);
    }
    let failures = Mutex::new(VecDeque::new());
    let handle = move |request: &Request| {
        // A page in a browser can't send the token, and a rebound DNS name can't pass as this address.
        let authorised = request
            .header("authorization")
            .and_then(|h| h.strip_prefix("Bearer "))
            .is_some_and(|t| same_token(t.trim(), &token));
        if !authorised {
            // Only wrong tokens are slowed: a stranger's guesses must not lock the owner out.
            if !note_failure(&mut failures.lock().unwrap(), Instant::now()) {
                return Response::error(429, "too many wrong tokens: wait a minute");
            }
            return Response::error(401, "missing or wrong token (see .horizon/api.json)");
        }
        if !request
            .header("host")
            .is_some_and(|h| panel::host_allowed(h, address))
        {
            return Response::error(403, "wrong Host");
        }
        if (request.method.as_str(), request.path.as_str()) == ("POST", "/api/v1/panel/login") {
            return match shared.panel.lock().unwrap().login_link() {
                Some(url) => Response::json(200, &json!({ "url": url })),
                None => Response::error(
                    409,
                    "the panel is off: set [panel] bind in server.toml and restart",
                ),
            };
        }
        route(&shared, request)
    };
    publish(path, endpoint, move || match tls {
        Some(tls) => http::serve_tls(listener, tls.config, handle),
        None => http::serve(listener, handle),
    })
}

fn publish(
    path: PathBuf,
    endpoint: Value,
    serve: impl FnOnce() -> std::io::Result<http::Listener>,
) -> Result<Endpoint, String> {
    // A client with a fixed token and port must not dispatch before discovery succeeds.
    write_private(&path, endpoint.to_string()).map_err(|e| format!("{}: {e}", path.display()))?;
    let listener = serve().map_err(|e| {
        let _ = std::fs::remove_file(&path);
        e.to_string()
    })?;
    Ok(Endpoint {
        path,
        _listener: listener,
    })
}

/// Counts a wrong token; false once [`panel::FAILURES_PER_MINUTE`] of them came in the last minute.
fn note_failure(failures: &mut VecDeque<Instant>, now: Instant) -> bool {
    failures.retain(|at| now.duration_since(*at) < Duration::from_secs(60));
    if failures.len() >= panel::FAILURES_PER_MINUTE {
        return false;
    }
    failures.push_back(now);
    true
}

/// The API's routes, for the CLI (with the token) and the panel (with a session).
pub fn route(shared: &Arc<Shared>, request: &Request) -> Response {
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/api/v1/status") => Response::json(200, &status(shared)),
        ("GET", "/api/v1/metrics") => {
            let since: u64 = request
                .param("since")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let samples: Vec<Value> = shared
                .metrics
                .lock()
                .unwrap()
                .iter()
                .filter(|m| m["t"].as_u64().is_some_and(|t| t > since))
                .cloned()
                .collect();
            Response::json(200, &json!({ "samples": samples }))
        }
        ("GET", "/api/v1/logs") => {
            let since = request
                .param("since")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let (next, lines) = shared.log.lock().unwrap().since(since);
            Response::json(200, &json!({ "next": next, "lines": lines }))
        }
        ("GET", "/api/v1/events") => crate::events::route(shared, request),
        ("POST", "/api/v1/command") => {
            let line = serde_json::from_slice::<Value>(&request.body)
                .ok()
                .and_then(|v| v["line"].as_str().map(str::to_owned));
            let Some(line) = line.filter(|l| !l.trim().is_empty() && !l.contains(['\n', '\r']))
            else {
                return Response::error(400, "the body must be {\"line\": \"<one command>\"}");
            };
            if shared.state.lock().unwrap().phase != Phase::Running {
                return Response::error(409, "the game isn't running right now");
            }
            if line
                .trim()
                .trim_start_matches('/')
                .split_whitespace()
                .next()
                == Some("restart")
                && let Err(error) = shared.check_restart()
            {
                return Response::error(409, &error);
            }
            match engine::Control::connect(&shared.dir)
                .and_then(|mut c| c.ask(&format!("console {}", line.trim_start_matches('/'))))
            {
                Ok(reply) => Response::json(200, &reply),
                Err(e) => Response::error(409, &format!("the game didn't answer: {e}")),
            }
        }
        ("POST", "/api/v1/stop") => {
            shared.shut_down();
            Response::json(200, &json!({ "ok": true }))
        }
        ("POST", "/api/v1/start") => {
            if shared.phase() != Phase::Stopped {
                return Response::error(409, "the game isn't stopped right now");
            }
            shared.restart.store(true, Ordering::SeqCst);
            shared.wake();
            Response::json(200, &json!({ "ok": true }))
        }
        ("POST", "/api/v1/restart") => {
            if let Err(error) = shared.check_restart() {
                return Response::error(409, &error);
            }
            shared.restart.store(true, Ordering::SeqCst);
            shared.wake();
            Response::json(200, &json!({ "ok": true }))
        }
        ("GET", "/api/v1/backups") => {
            let config = match Config::load(&shared.dir) {
                Ok(config) => config,
                Err(e) => return Response::error(409, &e),
            };
            let all = match backup::list_checked(&shared.dir, &config) {
                Ok(all) => all,
                Err(e) => return Response::error(409, &e),
            };
            let list: Vec<Value> = all
                .into_iter()
                .map(|b| json!({ "name": b.name, "bytes": b.bytes }))
                .collect();
            Response::json(
                200,
                &json!({ "backups": list, "path": backup::path_text(&config) }),
            )
        }
        ("POST", "/api/v1/backups") => {
            let body = match optional_body(&request.body) {
                Ok(body) => body,
                Err(response) => return response,
            };
            let name = match optional_text(&body, "name") {
                Ok(name) => name,
                Err(response) => return response,
            };
            let made = backup::file_name(std::time::SystemTime::now(), name)
                .and_then(|name| shared.back_up_with_config(&name));
            match made {
                Ok(made) => Response::json(
                    200,
                    &json!({
                        "name": made.path.file_name().map(|n| n.to_string_lossy()),
                        "path": made.path.display().to_string(),
                    }),
                ),
                Err(e) => Response::error(409, &e),
            }
        }
        ("POST", "/api/v1/restore") => {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
            let Some(name) = body["name"]
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty())
            else {
                return Response::error(400, "a backup name is required");
            };
            // Before anything is chosen: without its dimension the whole world would go back.
            let dimension = match optional_text(&body, "dimension") {
                Ok(dimension) => dimension,
                Err(response) => return response,
            };
            let config = match Config::load(&shared.dir) {
                Ok(config) => config,
                Err(e) => return Response::error(409, &e),
            };
            match backup::find_checked(&shared.dir, &config, name) {
                Ok((name, backups)) => {
                    let dimension = match dimension {
                        None => None,
                        Some(d) => match backup::dimension_folder(d) {
                            Ok((id, _)) => Some(id),
                            Err(e) => return Response::error(400, &e),
                        },
                    };
                    if let Err(error) = shared.check_restart() {
                        return Response::error(409, &error);
                    }
                    let mut restore = shared.restore.lock().unwrap();
                    *restore = Some(PendingRestore {
                        name: name.clone(),
                        dimension: dimension.clone(),
                        backups,
                    });
                    shared.restart.store(true, Ordering::SeqCst);
                    shared.wake();
                    Response::json(200, &json!({ "name": name, "dimension": dimension }))
                }
                Err(e) => Response::error(404, &e),
            }
        }
        ("POST", "/api/v1/update") => {
            let body = match optional_body(&request.body) {
                Ok(body) => body,
                Err(response) => return response,
            };
            let tag = match optional_text(&body, "tag") {
                Ok(tag) => tag.map(str::to_owned),
                Err(response) => return response,
            };
            let timeout = match (&body["timeout"], body["timeout"].as_u64()) {
                (Value::Null, _) => UPDATE_TIMEOUT,
                (_, Some(s)) => Duration::from_secs(s.max(1)).min(MAX_UPDATE_TIMEOUT),
                _ => return Response::error(400, "\"timeout\" is a whole number of seconds"),
            };
            match shared.start_update(tag, timeout) {
                Ok(()) => Response::json(200, &json!({ "ok": true })),
                Err(e) => Response::error(409, &e),
            }
        }
        ("GET", "/api/v1/metrics/prometheus") => admin::prometheus(shared),
        ("GET", "/api/v1/players") => admin::players(shared),
        ("GET", "/api/v1/mods") => admin::mods(shared),
        ("POST", "/api/v1/players/kick") => admin::act(shared, Action::Kick, &request.body),
        ("POST", "/api/v1/players/ban") => admin::act(shared, Action::Ban, &request.body),
        ("POST", "/api/v1/players/pardon") => admin::act(shared, Action::Pardon, &request.body),
        ("POST", "/api/v1/players/ban-ip") => admin::act(shared, Action::BanIp, &request.body),
        ("POST", "/api/v1/players/pardon-ip") => {
            admin::act(shared, Action::PardonIp, &request.body)
        }
        ("POST", "/api/v1/players/op") => admin::act(shared, Action::Op, &request.body),
        ("POST", "/api/v1/players/deop") => admin::act(shared, Action::Deop, &request.body),
        ("POST", "/api/v1/whitelist") => admin::act(shared, Action::Whitelist, &request.body),
        ("POST", "/api/v1/whitelist/add") => {
            admin::act(shared, Action::WhitelistAdd, &request.body)
        }
        ("POST", "/api/v1/whitelist/remove") => {
            admin::act(shared, Action::WhitelistRemove, &request.body)
        }
        ("DELETE", "/api/v1/backups") | ("GET", "/api/v1/backups/download") => {
            let name = request.param("name").unwrap_or_default();
            let name = name.as_str();
            let config = match Config::load(&shared.dir) {
                Ok(config) => config,
                Err(e) => return Response::error(409, &e),
            };
            let missing =
                || Response::error(404, "no such backup (`GET /api/v1/backups` lists them)");
            let backups = match backup::checked_directory(&shared.dir, &config) {
                Ok(Some(backups)) => backups,
                Ok(None) => return missing(),
                Err(e) => return Response::error(409, &e),
            };
            if !backup::list_in(&backups).iter().any(|b| b.name == name) {
                return missing();
            }
            if request.method == "DELETE" {
                match std::fs::remove_file(backups.join(name)) {
                    Ok(()) => {
                        crate::supervisor::note(
                            shared,
                            "INFO",
                            &format!("Control API: deleted the backup {name}"),
                        );
                        Response::json(200, &json!({ "name": name }))
                    }
                    Err(e) => Response::error(409, &e.to_string()),
                }
            } else {
                Response::file(backups.join(name), name)
            }
        }
        ("GET", "/api/v1/crash-reports") => {
            let list: Vec<Value> = crash_reports(&shared.dir)
                .into_iter()
                .map(|(name, bytes)| json!({ "name": name, "bytes": bytes }))
                .collect();
            Response::json(200, &json!({ "reports": list }))
        }
        ("GET", "/api/v1/crash-reports/read") => {
            // Only a name the listing holds is read, so a path (`../`, `/`) matches nothing.
            let name = request.param("name").unwrap_or_default();
            let name = name.as_str();
            if !crash_reports(&shared.dir).iter().any(|(n, _)| n == name) {
                return Response::error(
                    404,
                    "no such crash report (`GET /api/v1/crash-reports` lists them)",
                );
            }
            match std::fs::read(shared.dir.join(CRASH_DIR).join(name)) {
                Ok(bytes) => Response::text(
                    200,
                    "text/plain; charset=utf-8",
                    String::from_utf8_lossy(&bytes).into_owned(),
                ),
                Err(e) => Response::error(409, &e.to_string()),
            }
        }
        ("GET", "/api/v1/config") => match settings::shown(&shared.dir) {
            Ok(mut config) => {
                // The owner's commands and variables can hold passwords, and only the host sets them.
                for value in config["launch"]
                    .as_object_mut()
                    .into_iter()
                    .flat_map(|l| l.values_mut())
                {
                    if value.as_str() != Some("") {
                        *value = json!("(set)");
                    }
                }
                Response::json(200, &json!({ "config": config }))
            }
            Err(e) => Response::error(409, &e),
        },
        ("PATCH", "/api/v1/config") => patch_config(shared, &request.body),
        (_, path) if ROUTES.iter().any(|r| r.path == path) => Response::error(405, "wrong method"),
        _ => Response::error(404, "no such endpoint"),
    }
}

/// The body of a request that may come without one. One that can't be read is refused rather than taken for
/// none: `update` without its tag would download the newest release instead.
fn optional_body(body: &[u8]) -> Result<Value, Response> {
    if body.trim_ascii().is_empty() {
        return Ok(Value::Null);
    }
    match serde_json::from_slice(body) {
        Ok(value @ (Value::Object(_) | Value::Null)) => Ok(value),
        _ => Err(Response::error(400, "the body must be a JSON object")),
    }
}

/// A text of the body that may be left out or null.
fn optional_text<'a>(body: &'a Value, key: &str) -> Result<Option<&'a str>, Response> {
    match &body[key] {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text)),
        _ => Err(Response::error(400, &format!("{key:?} is a text"))),
    }
}

/// Where the game writes its crash reports, under the server folder.
const CRASH_DIR: &str = "crash-reports";

/// The crash reports (`*.txt` files directly in `crash-reports/`) with their sizes, newest name first.
fn crash_reports(dir: &std::path::Path) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = std::fs::read_dir(dir.join(CRASH_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok().filter(|m| m.is_file())?;
            let name = e.file_name().to_string_lossy().into_owned();
            name.ends_with(".txt").then_some((name, meta.len()))
        })
        .collect();
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out
}

/// `PATCH /api/v1/config`: `config set` for a program, without the settings that change who can reach the
/// server or what program it runs.
fn patch_config(shared: &Shared, body: &[u8]) -> Response {
    let body: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let Some(changes) = body["changes"].as_object().filter(|c| !c.is_empty()) else {
        return Response::error(
            400,
            "the body must be {\"changes\": {\"section.name\": value, ...}}",
        );
    };
    let mut lines = Vec::new();
    for (key, value) in changes {
        if !settings::changeable_remotely(key) {
            return Response::error(403, &format!("{key} can only be changed in server.toml"));
        }
        let text = match value {
            Value::String(s) if !s.contains(['\n', '\r']) => s.clone(),
            Value::Bool(_) | Value::Number(_) => value.to_string(),
            _ => {
                return Response::error(
                    400,
                    &format!("{key}: a value is one line of text, a number or true/false"),
                );
            }
        };
        lines.push(format!("{key}={text}"));
    }
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let live =
        |line: &str| shared.phase() == Phase::Running && settings::ask_game(&shared.dir, line);
    let running = matches!(shared.phase(), Phase::Running | Phase::Restarting);
    match settings::apply(
        &shared.dir,
        &lines,
        running.then_some(&live as &dyn Fn(&str) -> bool),
    ) {
        Ok(outcome) => {
            crate::supervisor::note(
                shared,
                "INFO",
                &format!("Control API: config set {}", lines.join(" ")),
            );
            Response::json(200, &outcome.to_json())
        }
        Err(e) => Response::error(400, &e),
    }
}

#[cfg(test)]
thread_local! {
    /// A shorter wait for the endpoint file in tests that expect it never to appear.
    pub(crate) static ENDPOINT_WAIT: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

/// How long `Client::open` waits for the endpoint file of a server that holds the lock.
fn endpoint_wait() -> Duration {
    #[cfg(test)]
    if let Some(wait) = ENDPOINT_WAIT.with(|w| w.get()) {
        return wait;
    }
    Duration::from_secs(5)
}

/// A local address to dial when the listener is bound to every interface (`0.0.0.0` or `::`).
fn connect_address(address: SocketAddr) -> SocketAddr {
    if address.ip().is_unspecified() {
        let loopback = if address.is_ipv4() {
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        } else {
            std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
        };
        SocketAddr::new(loopback, address.port())
    } else {
        address
    }
}

/// The API of the server running in a folder, for the CLI.
pub struct Client {
    address: SocketAddr,
    token: String,
    tls_fingerprint: Option<String>,
}

impl Client {
    /// The running server's API; `None` when no server runs in `dir`.
    pub fn open(dir: &Path) -> Result<Option<Self>, String> {
        if crate::supervisor::lock_if_idle(dir)?.is_some() {
            return Ok(None);
        }
        // The supervisor writes the endpoint just after taking the lock: give it a moment.
        let path = dir.join(ENDPOINT);
        let deadline = Instant::now() + endpoint_wait();
        let text = loop {
            match std::fs::read_to_string(&path) {
                Ok(text) => break text,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        };
        let v: Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let address = v["address"]
            .as_str()
            .and_then(|a| a.parse().ok())
            .ok_or_else(|| format!("{}: no address", path.display()))?;
        let token = v["token"].as_str().unwrap_or_default().to_owned();
        let tls_fingerprint = if v["tls"].as_bool().unwrap_or(false) {
            let fp = v["fingerprint"]
                .as_str()
                .filter(|fp| !fp.is_empty())
                .ok_or_else(|| format!("{}: TLS enabled without fingerprint", path.display()))?;
            management_tls::client_config_pinned(fp)?;
            Some(fp.to_owned())
        } else {
            None
        };
        Ok(Some(Self {
            address,
            token,
            tls_fingerprint,
        }))
    }

    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        self.call_within(method, path, body, Duration::from_secs(60))
    }

    /// Reads a server-sent event stream (`GET /api/v1/events`), one event at a time, until the server ends
    /// it (`Ok`) or stops answering.
    pub fn follow(&self, path: &str, mut each: impl FnMut(&Value)) -> Result<(), String> {
        use std::io::BufRead;
        let address = connect_address(self.address);
        // The stream sends a comment every 15 s: a minute of silence is a server gone.
        let mut stream = http::ClientStream::connect(
            address,
            self.tls_fingerprint.as_deref(),
            Duration::from_secs(60),
        )
        .map_err(|e| e.to_string())?;
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {}\r\nAccept: text/event-stream\r\nConnection: close\r\n\r\n",
            self.token
        )
        .map_err(|e| e.to_string())?;
        stream.flush().map_err(|e| e.to_string())?;
        let mut lines = std::io::BufReader::new(stream).lines();
        let status = lines.next().and_then(Result::ok).unwrap_or_default();
        if status.split_whitespace().nth(1) != Some("200") {
            return Err(format!("the server answered {status:?}"));
        }
        for line in lines {
            let line = line.map_err(|e| e.to_string())?;
            if let Some(event) = line
                .strip_prefix("data: ")
                .and_then(|d| serde_json::from_str(d).ok())
            {
                each(&event);
            }
        }
        Ok(())
    }

    /// A call that may take long (a backup of a big world).
    pub fn call_within(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
    ) -> Result<Value, String> {
        let result = match self.tls_fingerprint.as_deref() {
            Some(fp) => http::request_with_tls(
                connect_address(self.address),
                Some(fp),
                &self.token,
                method,
                path,
                body,
                timeout,
            ),
            None => http::request(
                connect_address(self.address),
                &self.token,
                method,
                path,
                body,
                timeout,
            ),
        };
        let (status, text) = result.map_err(|e| format!("the server didn't answer: {e}"))?;
        let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status == 200 {
            Ok(value)
        } else {
            Err(value["error"].as_str().unwrap_or(&text).to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_server_launch::config;

    #[test]
    fn a_log_number_from_before_a_restart_gets_every_line() {
        let mut log = Log::default();
        log.push("Starting".into());
        log.push("Done".into());
        assert_eq!(log.since(2), (2, Vec::new()));
        assert_eq!(log.since(900), (2, vec!["Starting".into(), "Done".into()]));
    }

    #[cfg(unix)]
    #[test]
    fn an_update_names_a_release_not_a_folder_around_it() {
        let root = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("horizon-server-update-tag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("releases/v2")).unwrap();
        let dir = root.join("server");
        std::fs::create_dir_all(&dir).unwrap();
        let shared = Shared::with_install(&dir, Some(Install { root: root.clone() }));
        for tag in ["..", ".", "", ".hidden", "v2/../v2", "..\\x", "C:", "C:x"] {
            let err = shared
                .start_update(Some(tag.into()), Duration::from_secs(1))
                .unwrap_err();
            assert!(err.contains("isn't installed"), "{tag:?}: {err}");
            assert!(shared.update.lock().unwrap().pending.is_none(), "{tag:?}");
        }
        shared
            .start_update(Some("v2".into()), Duration::from_secs(1))
            .unwrap();
        assert_eq!(
            shared
                .update
                .lock()
                .unwrap()
                .pending
                .as_ref()
                .map(|p| p.0.as_str()),
            Some("v2")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn wrong_tokens_are_limited_per_minute() {
        let (mut failures, start) = (VecDeque::new(), Instant::now());
        for _ in 0..10 {
            assert!(note_failure(&mut failures, start));
        }
        assert!(!note_failure(
            &mut failures,
            start + Duration::from_secs(59)
        ));
        assert!(note_failure(&mut failures, start + Duration::from_secs(60)));
    }

    #[test]
    fn tokens_compare_whole() {
        assert!(same_token("abc123", "abc123"));
        assert!(!same_token("abc123", "abc124"));
        assert!(!same_token("abc123", "abc1234"));
        assert!(!same_token("", "a"));
    }

    fn wire_reply(
        address: SocketAddr,
        method: &str,
        path: &str,
        host: &str,
        token: Option<&str>,
        body: &str,
    ) -> Value {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(address).unwrap();
        let authorization = token
            .map(|token| format!("Authorization: Bearer {token}\r\n"))
            .unwrap_or_default();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{authorization}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        stream.flush().unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        let mut lines = head.lines();
        let status = lines
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|status| status.parse::<u16>().ok())
            .unwrap();
        let headers: Vec<Value> = lines
            .filter_map(|line| {
                let (name, value) = line.split_once(": ")?;
                Some(json!([name, value]))
            })
            .collect();
        json!({
            "status": status,
            "headers": headers,
            "body": serde_json::from_str::<Value>(body).unwrap(),
        })
    }

    #[test]
    #[ignore = "daily"]
    fn auth_and_command_replies_match_api_v1_goldens() {
        let golden: Value =
            serde_json::from_str(include_str!("../testdata/api-v1-auth-command.json")).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-api-auth-command-goldens-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        let toml =
            crate::config::TEMPLATE.replace("token = \"\"", "token = \"test-token-for-api\"");
        std::fs::write(dir.join(crate::config::FILE), toml).unwrap();
        let shared = Shared::with_install(&dir, None);
        shared.set_phase(Phase::Stopped);
        let endpoint = start(shared).unwrap();
        let endpoint_info: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(ENDPOINT)).unwrap()).unwrap();
        let address: SocketAddr = endpoint_info["address"].as_str().unwrap().parse().unwrap();
        let token = endpoint_info["token"].as_str().unwrap();
        let host = address.to_string();
        let call =
            |case: &str, method: &str, path: &str, request_token: Option<&str>, body: &str| {
                let actual = wire_reply(address, method, path, &host, request_token, body);
                assert_eq!(actual, golden[case], "{case}");
            };
        let call_host = |case: &str, host: &str| {
            let actual = wire_reply(address, "GET", "/api/v1/status", host, Some(token), "");
            assert_eq!(actual, golden[case], "{case}");
        };
        call("missing_token", "GET", "/api/v1/status", None, "");
        call("wrong_token", "GET", "/api/v1/status", Some("wrong"), "");
        call_host("wrong_host", "example.invalid");
        call(
            "command_malformed",
            "POST",
            "/api/v1/command",
            Some(token),
            "not json",
        );
        call(
            "command_missing_line",
            "POST",
            "/api/v1/command",
            Some(token),
            "{}",
        );
        call(
            "command_newline",
            "POST",
            "/api/v1/command",
            Some(token),
            r#"{"line":"say hi\nthere"}"#,
        );
        call(
            "command_blank",
            "POST",
            "/api/v1/command",
            Some(token),
            r#"{"line":"   "}"#,
        );
        call(
            "command_stopped",
            "POST",
            "/api/v1/command",
            Some(token),
            r#"{"line":"list"}"#,
        );
        call("unknown_endpoint", "GET", "/api/v1/nope", Some(token), "");
        call("wrong_method", "GET", "/api/v1/command", Some(token), "");
        drop(endpoint);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn test_request(method: &str, path: &str, query: impl Into<String>, body: Vec<u8>) -> Request {
        Request {
            method: method.into(),
            path: path.into(),
            query: query.into(),
            headers: Vec::new(),
            body,
        }
    }

    fn observability_reply(mut response: Response, dynamic: &[&str]) -> Value {
        assert!(response.stream.is_none());
        let mut body = serde_json::from_str::<Value>(&response.body)
            .unwrap_or_else(|_| Value::String(response.body.clone()));
        for field in dynamic {
            if let Some(value) = body.get_mut(*field) {
                *value = json!("<dynamic>");
            }
        }
        if let Some(text) = body.as_str() {
            let text = text
                .lines()
                .map(|line| {
                    if line.starts_with("horizon_supervisor_uptime_seconds ") {
                        "horizon_supervisor_uptime_seconds <dynamic>"
                    } else {
                        line
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            body = Value::String(if response.body.ends_with('\n') {
                format!("{text}\n")
            } else {
                text
            });
        }
        json!({
            "status": response.status,
            "content_type": response.content_type,
            "headers": std::mem::take(&mut response.headers),
            "body": body,
        })
    }

    #[test]
    fn observability_replies_match_api_v1_goldens() {
        let golden: Value =
            serde_json::from_str(include_str!("../testdata/api-v1-observability.json")).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-api-observability-goldens-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shared = Shared::with_install(&dir, None);
        shared.set_phase(Phase::Stopped);
        {
            let mut state = shared.state.lock().unwrap();
            state.crashes = 2;
            state.last_crash = Some("exit status: 1".into());
            state.sample = json!({
                "t": 200,
                "rss_bytes": 536_870_912u64,
                "cpu_percent": 12.5,
                "game": {
                    "tps": 19.9,
                    "target_tps": 20.0,
                    "mspt": { "average": 8.25, "p50": 7.0, "p95": 12.5, "p99": 18.0 },
                    "players": [{ "name": "Alex" }, { "name": "Steve" }],
                    "max_players": 20,
                    "chunks": 321,
                },
            });
        }
        shared.record(json!({ "t": 100, "game": { "tps": 20.0 } }));
        shared.record(shared.state.lock().unwrap().sample.clone());
        shared.log.lock().unwrap().push("first line".into());
        shared.log.lock().unwrap().push("second line".into());

        let call = |path: &str, query: &str, dynamic: &[&str]| {
            observability_reply(
                route(&shared, &test_request("GET", path, query, Vec::new())),
                dynamic,
            )
        };
        let cases = [
            (
                "status_stopped",
                "/api/v1/status",
                "",
                &["pid", "uptime_seconds"][..],
            ),
            ("logs_all", "/api/v1/logs", "", &[][..]),
            ("logs_since", "/api/v1/logs", "since=1", &[][..]),
            ("logs_invalid_since", "/api/v1/logs", "since=nope", &[][..]),
            ("metrics_all", "/api/v1/metrics", "", &[][..]),
            ("metrics_since", "/api/v1/metrics", "since=100", &[][..]),
            (
                "metrics_invalid_since",
                "/api/v1/metrics",
                "since=nope",
                &[][..],
            ),
            (
                "prometheus_stopped",
                "/api/v1/metrics/prometheus",
                "",
                &[][..],
            ),
        ];
        for (case, path, query, dynamic) in cases {
            assert_eq!(call(path, query, dynamic), golden[case], "{case}");
        }
        shared.set_phase(Phase::Running);
        assert_eq!(
            call("/api/v1/metrics/prometheus", "", &[]),
            golden["prometheus_running"],
            "prometheus_running"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    const LIFECYCLE_GOLDENS: &str = include_str!("../testdata/api-v1-lifecycle.json");

    fn golden_phase(name: &str) -> Phase {
        match name {
            "starting" => Phase::Starting,
            "running" => Phase::Running,
            "stopped" => Phase::Stopped,
            "stopping" => Phase::Stopping,
            "restarting" => Phase::Restarting,
            _ => panic!("unknown golden phase {name:?}"),
        }
    }

    fn normalize_lifecycle_reply(path: &str, body: &mut Value) {
        if path == "/api/v1/status" {
            assert!(body["version"].is_string());
            assert!(body["pid"].is_u64());
            assert!(body["uptime_seconds"].is_u64());
            assert!(body["engine_uptime_seconds"].is_u64());
            body["version"] = json!("$VERSION");
            body["pid"] = json!("$PID");
            body["uptime_seconds"] = json!("$TIME");
            body["engine_uptime_seconds"] = json!("$TIME");
        }
    }

    #[test]
    fn lifecycle_replies_match_api_v1_goldens() {
        let cases: Value = serde_json::from_str(LIFECYCLE_GOLDENS).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-api-lifecycle-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
        for case in cases.as_array().unwrap() {
            let shared = Shared::with_install(&dir, None);
            let sample = json!({ "t": 200, "tps": 20, "players": 2 });
            {
                let mut state = shared.state.lock().unwrap();
                state.phase = golden_phase(case["phase"].as_str().unwrap());
                state.engine_pid = Some(4242);
                state.engine_started = Some(Instant::now());
                state.crashes = 2;
                state.last_crash = Some("exit status: 1".into());
                state.sample = sample.clone();
            }
            shared.record(json!({ "t": 100, "tps": 19, "players": 1 }));
            shared.record(sample);
            shared.log.lock().unwrap().push("first".into());
            shared.log.lock().unwrap().push("second".into());

            let raw_path = case["path"].as_str().unwrap();
            let (path, query) = raw_path.split_once('?').unwrap_or((raw_path, ""));
            let response = route(
                &shared,
                &test_request(case["method"].as_str().unwrap(), path, query, Vec::new()),
            );
            let mut body: Value = serde_json::from_str(&response.body).unwrap();
            normalize_lifecycle_reply(path, &mut body);
            assert_eq!(response.status, case["status"], "{}", case["name"]);
            assert_eq!(body, case["body"], "{}", case["name"]);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn log_keeps_the_last_lines_numbered() {
        let mut log = Log::default();
        for i in 0..LOG_LINES + 10 {
            log.push(i.to_string());
        }
        let (next, lines) = log.since(0);
        assert_eq!(next, (LOG_LINES + 10) as u64);
        assert_eq!(lines.len(), LOG_LINES);
        assert_eq!(lines[0], "10");
        let (next2, tail) = log.since(next - 2);
        assert_eq!(
            (next2, tail),
            (
                next,
                vec![(LOG_LINES + 8).to_string(), (LOG_LINES + 9).to_string()]
            )
        );
    }

    #[test]
    fn tokens_are_32_hex_digits_and_differ() {
        let (a, b) = (random_token(), random_token());
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    /// A restart marks the phase before the old game stops saving, so a backup
    /// then would zip files it is still writing.
    #[test]
    fn a_backup_while_the_game_is_still_restarting_waits() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-restart-backup-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
        let shared = Shared::new(&dir);
        shared.set_phase(Phase::Restarting);
        shared.state.lock().unwrap().engine_pid = Some(4242);
        let said = shared.back_up("test.zip").unwrap_err();
        assert!(said.contains("restarting"), "{said}");
        assert!(
            backup::list(&dir, &Config::load(&dir).unwrap_or_default()).is_empty(),
            "a refused backup writes nothing"
        );
        // The game is gone (crash backoff): nothing writes the world any more.
        shared.state.lock().unwrap().engine_pid = None;
        let after = shared.back_up("test.zip");
        assert!(
            after
                .as_ref()
                .err()
                .is_none_or(|e| !e.contains("restarting")),
            "{after:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_backup_requires_the_server_to_be_stopped() {
        use horizon_platform::world::world_storage::NATIVE_LEVEL;
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-api-native-backup-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join("world")).unwrap();
        std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
        std::fs::write(dir.join("world").join(NATIVE_LEVEL), b"native metadata").unwrap();
        let shared = Shared::new(&dir);
        for phase in [Phase::Running, Phase::Restarting] {
            shared.set_phase(phase);
            let error = shared.back_up("native.zip").unwrap_err();
            assert!(error.contains("with the server stopped"), "{error}");
            assert!(!dir.join(backup::DIR).exists());
        }
        shared.set_phase(Phase::Stopped);
        let world = dir.join("world");
        let converter =
            horizon_platform::world::session_lock::SessionLock::acquire(&world).unwrap();
        let err = shared.back_up("native.zip").unwrap_err();
        assert!(err.contains("already open"), "{err}");
        assert!(!dir.join(backup::DIR).join("native.zip").exists());
        assert!(!dir.join(backup::DIR).join("native.zip.part").exists());
        drop(converter);
        let backup = shared.back_up("native.zip").unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(backup).unwrap()).unwrap();
        assert_eq!(
            archive
                .by_name(&format!("world/{NATIVE_LEVEL}"))
                .unwrap()
                .size(),
            15
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn a_backup_whose_flush_fails_turns_saving_back_on() {
        check_live_backup_failure(true);
    }

    #[test]
    #[ignore = "daily"]
    fn a_backup_whose_list_is_unreadable_turns_saving_back_on() {
        check_live_backup_failure(false);
    }

    fn check_live_backup_failure(drop_flush: bool) {
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-backup-{drop_flush}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
        if !drop_flush {
            std::fs::create_dir(dir.join("ops.json")).unwrap();
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(
            horizon_server_launch::control_path(&dir),
            json!({"port": port, "token": "t"}).to_string(),
        )
        .unwrap();
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let heard = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut writer = stream;
                let mut line = String::new();
                while std::io::BufRead::read_line(&mut reader, &mut line).unwrap_or(0) > 0 {
                    let asked = line.trim().to_owned();
                    line.clear();
                    heard.lock().unwrap().push(asked.clone());
                    if drop_flush && asked == "console save-all flush" {
                        break;
                    }
                    let _ = std::io::Write::write_all(&mut writer, b"{\"ok\":true}\n");
                    if asked == "console save-on" {
                        return;
                    }
                }
            }
        });
        let shared = Shared::new(&dir);
        shared.set_phase(Phase::Running);
        let said = shared.back_up("test.zip").unwrap_err();
        let reason = if drop_flush {
            "didn't save"
        } else {
            "ops.json"
        };
        assert!(said.contains(reason), "{said}");
        assert!(!dir.join(backup::DIR).join("test.zip").exists());
        assert!(!dir.join(backup::DIR).join("test.zip.part").exists());
        let asked = asked.lock().unwrap().clone();
        let commands: Vec<&str> = asked
            .iter()
            .filter(|l| !l.starts_with("auth "))
            .map(String::as_str)
            .collect();
        assert_eq!(
            commands,
            [
                "console save-off",
                "console save-all flush",
                "console save-on"
            ],
            "saving goes back on after either failure"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_backup_rejects_control_errors_while_startup_is_finishing() {
        for (case, failed_command, expected_commands) in [
            (
                "save-off",
                "console save-off",
                vec!["console save-off", "console save-on"],
            ),
            (
                "flush",
                "console save-all flush",
                vec![
                    "console save-off",
                    "console save-all flush",
                    "console save-on",
                ],
            ),
        ] {
            let dir = std::env::temp_dir().join(format!(
                "horizon-server-backup-startup-error-{}-{case}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join(".horizon")).unwrap();
            std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            std::fs::write(
                horizon_server_launch::control_path(&dir),
                json!({"port": port, "token": "t"}).to_string(),
            )
            .unwrap();
            let asked = Arc::new(Mutex::new(Vec::<String>::new()));
            let heard = asked.clone();
            let failed_command = failed_command.to_owned();
            let server = std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                let mut handlers = Vec::new();
                while handlers.len() < 2 && std::time::Instant::now() < deadline {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            // On macOS it takes over the listener's non-blocking mode.
                            stream.set_nonblocking(false).unwrap();
                            let heard = heard.clone();
                            let failed_command = failed_command.clone();
                            handlers.push(std::thread::spawn(move || {
                                let mut reader =
                                    std::io::BufReader::new(stream.try_clone().unwrap());
                                let mut writer = stream;
                                let mut line = String::new();
                                while std::io::BufRead::read_line(&mut reader, &mut line)
                                    .unwrap_or(0)
                                    > 0
                                {
                                    let request = line.trim().to_owned();
                                    line.clear();
                                    heard.lock().unwrap().push(request.clone());
                                    let reply = if request == failed_command {
                                        b"{\"error\":\"the dedicated server is still starting\"}\n"
                                            .as_slice()
                                    } else {
                                        b"{\"ok\":true}\n".as_slice()
                                    };
                                    std::io::Write::write_all(&mut writer, reply).unwrap();
                                    // Keep this connection alive after an error. An old caller that
                                    // ignores the JSON error will continue to flush and can expose
                                    // the false-positive backup this test guards against.
                                    if request == "console save-on" {
                                        return;
                                    }
                                }
                            }));
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("accept control request: {error}"),
                    }
                }
                assert_eq!(handlers.len(), 2, "save-on uses a separate connection");
                for handler in handlers {
                    handler.join().unwrap();
                }
            });

            let shared = Shared::new(&dir);
            shared.set_phase(Phase::Running);
            let error = shared.back_up("test.zip").unwrap_err();
            assert!(error.contains("didn't save"), "{error}");
            server.join().unwrap();
            let requests = asked.lock().unwrap().clone();
            let commands: Vec<&str> = requests
                .iter()
                .filter(|request| !request.starts_with("auth "))
                .map(String::as_str)
                .collect();
            assert_eq!(commands, expected_commands, "{case}");
            assert!(
                backup::list(&dir, &Config::load(&dir).unwrap_or_default()).is_empty(),
                "{case} made a backup"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    #[ignore = "daily"]
    fn the_api_wants_its_token() {
        let dir = std::env::temp_dir().join(format!("horizon-server-api-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
        let shared = Shared::new(&dir);
        let _endpoint = start(shared.clone()).unwrap();
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(ENDPOINT)).unwrap()).unwrap();
        let address: SocketAddr = v["address"].as_str().unwrap().parse().unwrap();
        let token = v["token"].as_str().unwrap();
        let get = |token: &str| {
            http::request(
                address,
                token,
                "GET",
                "/api/v1/status",
                None,
                Duration::from_secs(5),
            )
            .unwrap()
        };
        assert_eq!(get("nope").0, 401);
        let (status, body) = get(token);
        assert_eq!(status, 200);
        let status: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(status["phase"], "starting");
        let (code, _) = http::request(
            address,
            token,
            "POST",
            "/api/v1/stop",
            None,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(code, 200);
        assert!(shared.stop.load(Ordering::SeqCst));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(ENDPOINT))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        drop(_endpoint);
        assert!(!dir.join(ENDPOINT).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[ignore = "daily"]
    fn a_token_and_a_port_from_server_toml() {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-api-fixed-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".horizon")).unwrap();
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let token = "a-token-for-the-discord-bot";
        let toml = config::TEMPLATE
            .replace(
                "[api]\nbind = \"\"",
                &format!("[api]\nbind = \"127.0.0.1:{port}\""),
            )
            .replace("token = \"\"", &format!("token = \"{token}\""));
        std::fs::write(dir.join(config::FILE), toml).unwrap();
        let _endpoint = start(Shared::new(&dir)).unwrap();
        let address: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
        let get = |token: &str| {
            http::request(
                address,
                token,
                "GET",
                "/api/v1/status",
                None,
                Duration::from_secs(5),
            )
            .unwrap()
            .0
        };
        assert_eq!((get(token), get("a-token-for-the-discord-bo")), (200, 401));
        drop(_endpoint);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn crash_reports_over_the_api() {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-api-crash-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("crash-reports")).unwrap();
        std::fs::write(dir.join("secret.txt"), "not a report").unwrap();
        std::fs::write(
            dir.join("crash-reports/crash-2026-11-01_10.00.00-server.txt"),
            "old",
        )
        .unwrap();
        std::fs::write(
            dir.join("crash-reports/crash-2026-11-02_10.00.00-server.txt"),
            "---- Horizon Crash Report ----\nOutOfMemory",
        )
        .unwrap();
        std::fs::write(dir.join("crash-reports/notes.log"), "skipped").unwrap();
        let shared = Shared::with_install(&dir, None);
        let get = |path: &str, query: &str| {
            let r = route(&shared, &test_request("GET", path, query, Vec::new()));
            (r.status, r.body)
        };
        let (status, body) = get("/api/v1/crash-reports", "");
        let list: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(status, 200);
        assert_eq!(list["reports"].as_array().unwrap().len(), 2);
        assert_eq!(
            list["reports"][0]["name"],
            "crash-2026-11-02_10.00.00-server.txt"
        );
        let (status, text) = get(
            "/api/v1/crash-reports/read",
            "name=crash-2026-11-02_10.00.00-server.txt",
        );
        assert_eq!(status, 200);
        assert!(text.contains("OutOfMemory"));
        for name in [
            "../secret.txt",
            "..%2Fsecret.txt",
            "/etc/passwd",
            "notes.log",
            "",
        ] {
            let (status, body) = get("/api/v1/crash-reports/read", &format!("name={name}"));
            assert_eq!(status, 404, "{name}");
            assert!(!body.contains("not a report"), "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn config_and_backups_over_the_api() {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-api-admin-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("backups")).unwrap();
        let toml =
            config::TEMPLATE.replace("token = \"\"", "token = \"a-token-for-the-discord-bot\"");
        std::fs::write(dir.join(config::FILE), toml).unwrap();
        std::fs::write(
            dir.join("backups/2026-10-31T12-00-00Z-manual.zip"),
            b"PK\x05\x06zip",
        )
        .unwrap();
        let shared = Shared::with_install(&dir, None);
        shared.set_phase(Phase::Restarting);
        let call = |method: &str, path: &str, query: &str, body: Value| {
            let response = route(
                &shared,
                &test_request(method, path, query, body.to_string().into_bytes()),
            );
            (
                response.status,
                serde_json::from_str::<Value>(&response.body).unwrap_or(Value::Null),
            )
        };
        let (status, config) = call("GET", "/api/v1/config", "", Value::Null);
        assert_eq!(
            (status, &config["config"]["api"]["token"]),
            (200, &json!("(set)"))
        );
        assert_eq!(config["config"]["world"]["difficulty"], "easy");
        let (status, outcome) = call(
            "PATCH",
            "/api/v1/config",
            "",
            json!({ "changes": { "world.difficulty": "hard", "server.max_players": 50 } }),
        );
        assert_eq!(status, 200, "{outcome}");
        // The game is down between a crash and its restart: both wait for its start.
        assert_eq!(
            outcome["restart"],
            json!(["server.max_players", "world.difficulty"])
        );
        let saved = config::Config::load(&dir).unwrap();
        assert_eq!(
            (saved.world.difficulty.as_str(), saved.server.max_players),
            ("hard", 50)
        );
        for key in [
            "engine.path",
            "api.allow_public",
            "panel.bind",
            "properties.enable-rcon",
            "anticheat.strikes=",
        ] {
            let (status, _) = call(
                "PATCH",
                "/api/v1/config",
                "",
                json!({ "changes": { key: "x" } }),
            );
            assert_eq!(status, 403, "{key}");
        }
        let (status, _) = call(
            "PATCH",
            "/api/v1/config",
            "",
            json!({ "changes": { "world.difficulty": "brutal" } }),
        );
        assert_eq!(status, 400);
        assert_eq!(config::Config::load(&dir).unwrap().world.difficulty, "hard");

        let name = "2026-10-31T12-00-00Z-manual.zip";
        let response = route(
            &shared,
            &test_request(
                "GET",
                "/api/v1/backups/download",
                format!("name={name}"),
                Vec::new(),
            ),
        );
        assert!(response.stream.is_some());
        assert!(response.headers.contains(&("Content-Length", "7".into())));
        let (status, _) = call(
            "DELETE",
            "/api/v1/backups",
            "name=../server.toml",
            Value::Null,
        );
        assert_eq!(status, 404);
        assert_eq!(
            call(
                "DELETE",
                "/api/v1/backups",
                &format!("name={name}"),
                Value::Null
            )
            .0,
            200
        );
        assert!(backup::list(&dir, &Config::load(&dir).unwrap_or_default()).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restore_requires_a_nonblank_backup_name() {
        let root = std::env::temp_dir().join(format!(
            "horizon-server-restore-validation-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("backups")).unwrap();
        // One backup: a blank name used to match it as a prefix and restore it (#20180).
        std::fs::write(root.join("backups/2026-01-01_00-00-00-manual.zip"), b"zip").unwrap();
        let shared = Shared::with_install(&root, None);
        for body in [
            "",
            "{}",
            r#"{"name":null}"#,
            r#"{"name":42}"#,
            r#"{"name":""}"#,
            r#"{"name":" "}"#,
        ] {
            let response = route(
                &shared,
                &test_request("POST", "/api/v1/restore", "", body.as_bytes().to_vec()),
            );
            assert_eq!(response.status, 400, "{body:?}");
            assert!(shared.restore.lock().unwrap().is_none(), "{body:?}");
            assert!(!shared.restart.load(Ordering::SeqCst), "{body:?}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_body_that_cant_be_read_changes_nothing() {
        let root = std::env::temp_dir().join(format!(
            "horizon-server-api-unread-body-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("backups")).unwrap();
        std::fs::write(root.join(config::FILE), config::TEMPLATE).unwrap();
        std::fs::write(root.join("backups/old.zip"), b"PK\x05\x06zip").unwrap();
        let shared = Shared::with_install(&root, None);
        shared.set_phase(Phase::Stopped);
        for (path, body) in [
            ("restore", r#"{"name":"old","dimension":-1}"#),
            (
                "restore",
                r#"{"name":"old","dimension":["minecraft:the_nether"]}"#,
            ),
            ("update", r#"{"tag":"v1""#),
            ("update", r#"{"tag":12}"#),
            ("update", r#""v1""#),
            ("update", r#"{"timeout":"60"}"#),
            ("backups", r#"{"name":7}"#),
            ("backups", "name=before"),
            ("players/ban", r#"{"name":"Kim0","reason":["griefing"]}"#),
        ] {
            let path = format!("/api/v1/{path}");
            let request = test_request("POST", &path, "", body.as_bytes().to_vec());
            let response = route(&shared, &request);
            assert_eq!(response.status, 400, "{path} {body}: {}", response.body);
        }
        assert!(shared.restore.lock().unwrap().is_none());
        assert!(!shared.restart.load(Ordering::SeqCst));
        assert_eq!(backup::list_in(&root.join("backups")).len(), 1);
        // Left out or null, the dimension still means the whole world.
        let body = br#"{"name":"old","dimension":null}"#.to_vec();
        let response = route(&shared, &test_request("POST", "/api/v1/restore", "", body));
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(
            shared.restore.lock().unwrap().take().unwrap().dimension,
            None
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_backup_with_a_space_in_its_name_is_found() {
        let root = std::env::temp_dir().join(format!(
            "horizon-server-api-backup-space-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("backups")).unwrap();
        std::fs::write(root.join(config::FILE), config::TEMPLATE).unwrap();
        let file = root.join("backups/before the move.zip");
        std::fs::write(&file, b"PK\x05\x06zip").unwrap();
        let shared = Shared::with_install(&root, None);
        let status = |method: &str, path: &str| {
            let query = "name=before%20the%20move.zip";
            let path = format!("/api/v1/{path}");
            route(&shared, &test_request(method, &path, query, Vec::new())).status
        };
        assert_eq!(status("GET", "backups/download"), 200);
        assert_eq!(status("DELETE", "backups"), 200);
        assert!(!file.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn backups_api_follows_the_configured_backup_folder() {
        let root = std::env::temp_dir().join(format!(
            "horizon-server-api-backup-path-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("server");
        let archive = root.join("archive");
        std::fs::create_dir_all(dir.join("world")).unwrap();
        std::fs::write(dir.join("world/level.dat"), b"level").unwrap();
        std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
        crate::config::update(
            &dir,
            "backups",
            "path",
            toml::Value::String(archive.to_string_lossy().into_owned()),
        )
        .unwrap();
        let shared = Shared::with_install(&dir, None);
        shared.set_phase(Phase::Stopped);
        let request = |method: &str, path: &str, query: &str, body: &[u8]| {
            route(&shared, &test_request(method, path, query, body.to_vec()))
        };
        let response = request("POST", "/api/v1/backups", "", br#"{"name":"custom"}"#);
        assert_eq!(response.status, 200, "{}", response.body);
        let body = serde_json::from_str::<Value>(&response.body).unwrap();
        let made = body["name"].as_str().unwrap().to_owned();
        assert_eq!(
            body["path"],
            archive.join(&made).display().to_string(),
            "the reply names the folder the backup was actually written to"
        );
        assert!(archive.join(&made).is_file());
        assert!(!dir.join("backups").exists());

        let response = request("GET", "/api/v1/backups", "", &[]);
        assert_eq!(response.status, 200, "{}", response.body);
        let list = serde_json::from_str::<Value>(&response.body).unwrap();
        assert_eq!(list["backups"][0]["name"], made);
        assert_eq!(list["path"], archive.to_string_lossy().as_ref());
        let response = request(
            "POST",
            "/api/v1/restore",
            "",
            format!(r#"{{"name":"{made}"}}"#).as_bytes(),
        );
        assert_eq!(response.status, 200, "{}", response.body);
        let pending = shared.restore.lock().unwrap().clone().unwrap();
        assert_eq!(pending.name, made);
        assert_eq!(
            pending.backups,
            archive.canonicalize().unwrap(),
            "the accepted restore keeps the folder chosen at acceptance"
        );
        let download = backup_reply(request(
            "GET",
            "/api/v1/backups/download",
            &format!("name={made}"),
            &[],
        ));
        assert_eq!(download["status"], 200);
        assert!(download["body"].is_string());
        let response = request("DELETE", "/api/v1/backups", &format!("name={made}"), &[]);
        assert_eq!(response.status, 200, "{}", response.body);
        assert!(!archive.join(&made).exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn backups_inside_the_world_are_refused_for_list_download_and_delete() {
        let root = std::env::temp_dir().join(format!(
            "horizon-server-api-backup-inside-world-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("server");
        let datapacks = dir.join("world/datapacks");
        std::fs::create_dir_all(&datapacks).unwrap();
        std::fs::write(datapacks.join("pack.zip"), b"not a backup").unwrap();
        std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
        crate::config::update(
            &dir,
            "backups",
            "path",
            toml::Value::String(datapacks.to_string_lossy().into_owned()),
        )
        .unwrap();
        let shared = Shared::with_install(&dir, None);
        shared.set_phase(Phase::Stopped);
        let request = |method: &str, path: &str, query: &str| {
            route(&shared, &test_request(method, path, query, Vec::new()))
        };
        assert_eq!(request("GET", "/api/v1/backups", "").status, 409);
        assert_eq!(
            request("GET", "/api/v1/backups/download", "name=pack.zip").status,
            409
        );
        assert_eq!(
            request("DELETE", "/api/v1/backups", "name=pack.zip").status,
            409
        );
        assert!(datapacks.join("pack.zip").is_file());
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn backup_reply(mut response: Response) -> Value {
        let body = if let Some(write) = response.stream.take() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (server, _) = listener.accept().unwrap();
            write(&mut http::Body::Plain(&server));
            server.shutdown(std::net::Shutdown::Write).unwrap();
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut client, &mut bytes).unwrap();
            Value::String(
                bytes
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<Vec<_>>()
                    .join(""),
            )
        } else {
            serde_json::from_str(&response.body).unwrap()
        };
        json!({
            "status": response.status,
            "content_type": response.content_type,
            "headers": response.headers,
            "body": body,
        })
    }

    #[test]
    #[ignore = "daily"]
    fn backup_replies_match_api_v1_goldens() {
        let golden: Value =
            serde_json::from_str(include_str!("../testdata/api-v1-backups.json")).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-api-backup-goldens-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("backups")).unwrap();
        std::fs::create_dir_all(dir.join("world/dimensions/minecraft/the_end")).unwrap();
        std::fs::write(dir.join(crate::config::FILE), crate::config::TEMPLATE).unwrap();
        std::fs::write(dir.join("world/level.dat"), b"level").unwrap();
        std::fs::write(
            dir.join("world/dimensions/minecraft/the_end/region.mca"),
            b"end",
        )
        .unwrap();
        let name = "2026-11-04_00-00-00-golden.zip";
        std::fs::write(dir.join("backups").join(name), b"PK\x05\x06zip").unwrap();
        let shared = Shared::with_install(&dir, None);
        shared.set_phase(Phase::Stopped);
        let call = |method: &str, target: &str, body: Value| {
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            route(
                &shared,
                &test_request(method, path, query, body.to_string().into_bytes()),
            )
        };
        let check = |case: &str, response: Response| {
            assert_eq!(backup_reply(response), golden[case], "{case}");
        };
        check("list", call("GET", "/api/v1/backups", Value::Null));
        check(
            "download",
            call(
                "GET",
                &format!("/api/v1/backups/download?name={name}"),
                Value::Null,
            ),
        );
        check(
            "restore",
            call("POST", "/api/v1/restore", json!({ "name": name })),
        );
        check(
            "restore_dimension",
            call(
                "POST",
                "/api/v1/restore",
                json!({ "name": name, "dimension": "the_end" }),
            ),
        );
        check(
            "bad_dimension",
            call(
                "POST",
                "/api/v1/restore",
                json!({ "name": name, "dimension": "../end" }),
            ),
        );
        check(
            "restore_missing",
            call("POST", "/api/v1/restore", json!({ "name": "missing" })),
        );
        check(
            "delete_missing",
            call("DELETE", "/api/v1/backups?name=../server.toml", Value::Null),
        );
        check(
            "delete",
            call(
                "DELETE",
                &format!("/api/v1/backups?name={name}"),
                Value::Null,
            ),
        );
        check("list_empty", call("GET", "/api/v1/backups", Value::Null));

        let mut created = backup_reply(call(
            "POST",
            "/api/v1/backups",
            json!({ "name": "created" }),
        ));
        let created_name = created["body"]["name"].as_str().unwrap();
        assert!(created_name.ends_with("-created.zip"));
        assert!(dir.join("backups").join(created_name).is_file());
        created["body"]["name"] = json!("$BACKUP");
        created["body"]["path"] = json!("$BACKUP_PATH");
        assert_eq!(created, golden["create"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stopped_supervisor_can_edit_lists_and_start_again() {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-api-stopped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(config::FILE), config::TEMPLATE).unwrap();
        config::update(&dir, "server", "online_mode", toml::Value::Boolean(false)).unwrap();
        let shared = Shared::with_install(&dir, None);
        shared.set_phase(Phase::Stopped);
        let request = |method: &str, path: &str, body: &[u8]| {
            route(&shared, &test_request(method, path, "", body.to_vec()))
        };
        let response = request("POST", "/api/v1/players/op", br#"{"name":"Alex"}"#);
        assert_eq!(response.status, 200, "{}", response.body);
        assert!(response.body.contains("Made Alex a server operator"));
        let response = request("POST", "/api/v1/start", b"");
        assert_eq!(response.status, 200, "{}", response.body);
        assert!(shared.restart.load(Ordering::SeqCst));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn config_reply(response: Response) -> Value {
        assert!(response.stream.is_none());
        json!({
            "status": response.status,
            "content_type": response.content_type,
            "headers": response.headers,
            "body": serde_json::from_str::<Value>(&response.body).unwrap(),
        })
    }

    #[test]
    fn config_replies_match_api_v1_goldens() {
        let golden: Value =
            serde_json::from_str(include_str!("../testdata/api-v1-config.json")).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "horizon-server-api-config-goldens-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let toml = crate::config::TEMPLATE
            .replace("token = \"\"", "token = \"a-token-for-the-config-test\"")
            .replace(
                "webhook = \"\"",
                "webhook = \"https://discord.com/api/webhooks/123/config-test\"",
            );
        std::fs::write(dir.join(crate::config::FILE), toml).unwrap();
        let shared = Shared::with_install(&dir, None);
        shared.set_phase(Phase::Stopped);
        let call = |method: &str, body: &[u8]| {
            config_reply(route(
                &shared,
                &test_request(method, "/api/v1/config", "", body.to_vec()),
            ))
        };
        let check = |case: &str, method: &str, body: &[u8]| {
            assert_eq!(call(method, body), golden[case], "{case}");
        };

        check("get", "GET", b"");
        check("malformed", "PATCH", b"not json");
        check(
            "protected",
            "PATCH",
            br#"{"changes":{"api.token":"replacement"}}"#,
        );
        check(
            "invalid_range",
            "PATCH",
            br#"{"changes":{"server.max_players":0}}"#,
        );
        check(
            "invalid_shape",
            "PATCH",
            br#"{"changes":{"world.seed":[1,2]}}"#,
        );
        check(
            "unknown",
            "PATCH",
            br#"{"changes":{"server.unknown":true}}"#,
        );
        check(
            "patch_stopped",
            "PATCH",
            br#"{"changes":{"world.difficulty":"hard","server.max_players":50}}"#,
        );

        shared.set_phase(Phase::Running);
        check(
            "patch_running",
            "PATCH",
            br#"{"changes":{"server.port":25566,"backups.keep":7}}"#,
        );
        let saved = crate::config::Config::load(&dir).unwrap();
        assert_eq!(
            (
                saved.world.difficulty.as_str(),
                saved.server.max_players,
                saved.server.port,
                saved.backups.keep,
            ),
            ("hard", 50, 25566, 7)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn tls_test_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("horizon-server-api-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_api_config(dir: &Path, api_section: &str) {
        let toml = format!("{}\n", config::TEMPLATE.split("[api]").next().unwrap()) + api_section;
        // Keep everything after `[api]` (sections like `[transfer]`, `[discord]`) intact.
        let rest = config::TEMPLATE
            .split("[transfer]")
            .nth(1)
            .map(|s| format!("\n[transfer]{s}"))
            .unwrap_or_default();
        std::fs::write(dir.join(config::FILE), format!("{toml}{rest}")).unwrap();
    }

    #[test]
    fn failed_publication_releases_the_control_port() {
        let dir = tls_test_dir("failed-publication");
        let path = dir.join(ENDPOINT);
        std::fs::create_dir_all(&path).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let result = publish(path, json!({"address": address}), move || {
            drop(listener);
            panic!("must not serve before publication succeeds")
        });
        assert!(result.is_err());
        let _rebound = TcpListener::bind(address).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dropping_the_endpoint_withdraws_discovery_without_waiting_for_streams() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpStream;

        let dir = tls_test_dir("drop-live");
        write_api_config(&dir, "[api]\nbind = \"127.0.0.1:0\"\n");
        let _lock = crate::supervisor::lock(&dir).unwrap();
        let endpoint = start(Shared::new(&dir)).unwrap();
        let client = Client::open(&dir).unwrap().unwrap();
        let address = client.address;
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(
            stream,
            "GET /api/v1/events HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {}\r\nAccept: text/event-stream\r\n\r\n",
            client.token
        )
        .unwrap();
        let mut lines = BufReader::new(stream).lines();
        assert!(lines.next().unwrap().unwrap().starts_with("HTTP/1.1 200"));
        let (done, stopped) = std::sync::mpsc::channel();
        let shutdown = std::thread::spawn(move || {
            drop(endpoint);
            done.send(()).unwrap();
        });
        stopped.recv_timeout(Duration::from_secs(3)).unwrap();
        shutdown.join().unwrap();
        assert!(!dir.join(ENDPOINT).exists());
        assert!(TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err());
        drop(lines);
        drop(_lock);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tls_false_serves_plain_http_and_refuses_public_bind() {
        let dir = tls_test_dir("tls-off");
        write_api_config(
            &dir,
            "[api]\nbind = \"0.0.0.0:0\"\ntoken = \"a-token-for-tls-testing\"\ntls = false\nallow_public = true\n",
        );
        let err = start(Shared::new(&dir))
            .err()
            .expect("0.0.0.0 without TLS must fail");
        assert!(
            err.contains("plain HTTP") && err.contains("tls = true"),
            "{err}"
        );

        write_api_config(
            &dir,
            "[api]\nbind = \"127.0.0.1:0\"\ntoken = \"a-token-for-tls-testing\"\ntls = false\n",
        );
        let _lock = crate::supervisor::lock(&dir).unwrap();
        let _endpoint = start(Shared::new(&dir)).unwrap();
        let info: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(ENDPOINT)).unwrap()).unwrap();
        assert!(info.get("tls").is_none(), "{info}");
        assert!(info.get("fingerprint").is_none(), "{info}");
        let address: SocketAddr = info["address"].as_str().unwrap().parse().unwrap();
        let (status, _) = http::request(
            address,
            "a-token-for-tls-testing",
            "GET",
            "/api/v1/status",
            None,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(status, 200);
        let client = Client::open(&dir).unwrap().unwrap();
        assert_eq!(
            client.call("GET", "/api/v1/status", None).unwrap()["pid"],
            std::process::id()
        );
        drop(_endpoint);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tls_true_with_no_keystore_generates_reuses_and_pins() {
        use std::io::Read;
        let dir = tls_test_dir("tls-self-signed");
        let token = "a-token-for-tls-testing-on-a-public-bind";
        write_api_config(
            &dir,
            &format!("[api]\nbind = \"0.0.0.0:0\"\ntoken = \"{token}\"\ntls = true\n"),
        );
        let _lock = crate::supervisor::lock(&dir).unwrap();
        let shared = Shared::new(&dir);
        let endpoint = start(shared.clone()).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for file in [GENERATED_KEYSTORE, GENERATED_KEYSTORE_PASSWORD, ENDPOINT] {
                let mode = std::fs::metadata(dir.join(file))
                    .unwrap()
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o600, "{file}");
            }
        }

        let info: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(ENDPOINT)).unwrap()).unwrap();
        assert_eq!(info["tls"], true);
        let fp = info["fingerprint"].as_str().unwrap().to_owned();
        assert_eq!(fp.len(), 32 * 3 - 1, "{fp}");
        let (_, logs) = shared.log.lock().unwrap().since(0);
        assert!(
            logs.iter()
                .any(|l| l.contains(&format!("Control API TLS certificate SHA-256: {fp}"))),
            "{logs:?}"
        );

        let bound: SocketAddr = info["address"].as_str().unwrap().parse().unwrap();
        assert!(bound.ip().is_unspecified(), "{bound}");
        let connect = connect_address(bound);

        // Pinned request succeeds with the token.
        let (status, body) = http::request_with_tls(
            connect,
            Some(&fp),
            token,
            "GET",
            "/api/v1/status",
            None,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(status, 200, "{body}");
        assert_eq!(
            Client::open(&dir)
                .unwrap()
                .unwrap()
                .call("GET", "/api/v1/status", None)
                .unwrap()["pid"],
            std::process::id()
        );

        // Wrong token and wrong Host stay enforced over TLS.
        let (status, _) = http::request_with_tls(
            connect,
            Some(&fp),
            "wrong-token-value",
            "GET",
            "/api/v1/status",
            None,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(status, 401);
        let mut wrong_host =
            http::ClientStream::connect(connect, Some(&fp), Duration::from_secs(5)).unwrap();
        write!(
            wrong_host,
            "GET /api/v1/status HTTP/1.1\r\nHost: evil.example:{}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n",
            bound.port()
        )
        .unwrap();
        wrong_host.flush().unwrap();
        let mut wrong_host_text = String::new();
        wrong_host.read_to_string(&mut wrong_host_text).unwrap();
        assert!(
            wrong_host_text.starts_with("HTTP/1.1 403 "),
            "{wrong_host_text}"
        );

        // Wrong fingerprint is rejected during handshake.
        let wrong_fp = "00:".repeat(31) + "00";
        assert!(
            http::request_with_tls(
                connect,
                Some(&wrong_fp),
                token,
                "GET",
                "/api/v1/status",
                None,
                Duration::from_secs(5),
            )
            .is_err()
        );

        // Plain HTTP to the TLS listener gets no HTTP reply.
        let mut plain = std::net::TcpStream::connect(connect).unwrap();
        plain
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let _ = write!(
            plain,
            "GET /api/v1/status HTTP/1.1\r\nHost: {connect}\r\nAuthorization: Bearer {token}\r\n\r\n"
        );
        let mut raw = Vec::new();
        let _ = plain.read_to_end(&mut raw);
        assert!(!raw.starts_with(b"HTTP"), "{raw:?}");

        // Restarting reuses the generated keystore and fingerprint.
        drop(endpoint);
        let endpoint2 = start(Shared::new(&dir)).unwrap();
        let info2: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(ENDPOINT)).unwrap()).unwrap();
        assert_eq!(info2["fingerprint"], fp);
        drop(endpoint2);

        // A keystore without its password file fails cleanly instead of replacing the cert.
        std::fs::remove_file(dir.join(GENERATED_KEYSTORE_PASSWORD)).unwrap();
        let err = start(Shared::new(&dir))
            .err()
            .expect("missing password file must fail");
        assert!(err.contains(GENERATED_KEYSTORE_PASSWORD), "{err}");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tls_true_with_keystore_and_env_password_precedence() {
        let dir = tls_test_dir("tls-keystore");
        let token = "a-token-for-tls-testing";
        let keystore_pw = management_tls::generate_at(&dir, "custom.p12", "127.0.0.1").unwrap();
        let expected_fp = management_tls::load(&dir, "custom.p12", &keystore_pw)
            .unwrap()
            .fingerprint;

        // Config password works when env var is not set.
        write_api_config(
            &dir,
            &format!(
                "[api]\nbind = \"127.0.0.1:0\"\ntoken = \"{token}\"\ntls = true\ntls_keystore = \"custom.p12\"\ntls_keystore_password = \"{keystore_pw}\"\n"
            ),
        );
        let _lock = crate::supervisor::lock(&dir).unwrap();
        let _endpoint = start(Shared::new(&dir)).unwrap();
        let info: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(ENDPOINT)).unwrap()).unwrap();
        assert_eq!(info["fingerprint"], expected_fp);
        let address: SocketAddr = info["address"].as_str().unwrap().parse().unwrap();
        let (status, _) = http::request_with_tls(
            address,
            Some(&expected_fp),
            token,
            "GET",
            "/api/v1/status",
            None,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(status, 200);
        drop(_endpoint);

        // Env var overrides a wrong config password.
        write_api_config(
            &dir,
            &format!(
                "[api]\nbind = \"127.0.0.1:0\"\ntoken = \"{token}\"\ntls = true\ntls_keystore = \"custom.p12\"\ntls_keystore_password = \"wrong-config-password\"\n"
            ),
        );
        assert!(start(Shared::new(&dir)).is_err());

        let wrong_cfg = Config::load(&dir).unwrap().api;
        assert!(load_tls_with_env(&dir, &wrong_cfg, "127.0.0.1", |_| None).is_err());
        let overridden = load_tls_with_env(&dir, &wrong_cfg, "127.0.0.1", |var| {
            assert_eq!(var, TLS_PASSWORD_VARIABLE);
            Some(keystore_pw.clone())
        })
        .unwrap();
        assert_eq!(overridden.fingerprint, expected_fp);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tls_true_streams_backup_download() {
        let dir = tls_test_dir("tls-stream");
        let token = "a-token-for-tls-testing";
        std::fs::create_dir_all(dir.join("backups")).unwrap();
        let payload = "PK\x03\x04".repeat(4096);
        std::fs::write(
            dir.join("backups/2026-12-19T00-00-00Z-tls.zip"),
            payload.as_bytes(),
        )
        .unwrap();
        write_api_config(
            &dir,
            &format!("[api]\nbind = \"127.0.0.1:0\"\ntoken = \"{token}\"\ntls = true\n"),
        );
        let _endpoint = start(Shared::new(&dir)).unwrap();
        let info: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(ENDPOINT)).unwrap()).unwrap();
        let address: SocketAddr = info["address"].as_str().unwrap().parse().unwrap();
        let fp = info["fingerprint"].as_str().unwrap();
        let (status, body) = http::request_with_tls(
            address,
            Some(fp),
            token,
            "GET",
            "/api/v1/backups/download?name=2026-12-19T00-00-00Z-tls.zip",
            None,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(status, 200);
        assert_eq!(body.as_bytes(), payload.as_bytes());
        drop(_endpoint);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
