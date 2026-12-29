//! horizon-ctl: play and script a running Horizon client through its control
//! socket, from a shell, a script or an AI agent (`horizon-ctl mcp`).
#![forbid(unsafe_code)]
extern crate horizon_client_lib as horizon_client;
mod commands;
mod evidence;
mod launch;
mod mcp;
mod secure_temp;
mod session;

use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, atomic::AtomicBool},
    thread,
    time::{Duration, Instant},
};

use horizon_client::control::Stream;
use serde_json::{Value, json};

/// Exit statuses.
const GAME_ERROR: u8 = 1;
const USAGE: u8 = 2;
const UNREACHABLE: u8 = 3;
/// No AI is on (`horizon_core::no_ai`): agent control is off.
const DENIED: u8 = 4;
/// `--api LINE`: the game speaks another protocol line.
const API_MISMATCH: u8 = 5;

/// A failure, with the exit status it maps to.
#[derive(Debug)]
pub struct Failure {
    pub reply: Value,
    pub status: u8,
}
impl Failure {
    fn usage(message: impl Into<String>) -> Self {
        Self {
            reply: json!({ "error": message.into(), "kind": "usage" }),
            status: USAGE,
        }
    }
    /// No AI is on in the game's home.
    fn denied() -> Self {
        Self {
            reply: json!({ "error": horizon_core::no_ai::REFUSAL, "kind": "denied" }),
            status: DENIED,
        }
    }
    fn unreachable(message: impl Into<String>) -> Self {
        Self {
            reply: json!({ "error": message.into(), "kind": "connection" }),
            status: UNREACHABLE,
        }
    }
    fn timeout(message: impl Into<String>) -> Self {
        Self {
            reply: json!({ "error": message.into(), "kind": "timeout" }),
            status: UNREACHABLE,
        }
    }
}

pub struct Client {
    reader: BufReader<Stream>,
    private: bool,
    owner_closed: Option<Arc<AtomicBool>>,
    startup: Option<Instant>,
    timeout: Option<Duration>,
}

impl Client {
    fn connect(path: &Path, timeout: Option<Duration>) -> Result<Self, Failure> {
        let private = session::endpoint_id(path).is_some();
        if private {
            let metadata = secure_temp::metadata(path)
                .map_err(|_| Failure::unreachable("private endpoint unavailable"))?;
            if horizon_client::control::uses_tcp(path)
                && (!metadata.is_file() || metadata.len() > 4096)
            {
                return Err(Failure::unreachable("invalid private endpoint"));
            }
        }
        let stream = if private {
            horizon_client::control::connect_bounded(path)
        } else {
            horizon_client::control::connect(path)
        }.map_err(|e| {
            if private {
                // A failed auth reply can echo the endpoint's token.
                return Failure::unreachable(format!("cannot connect to private endpoint ({:?})", e.kind()));
            }
            Failure::unreachable(format!(
                "cannot connect to {} ({e}); is the game running with --control? Start one with: horizon-ctl launch --world NAME",
                path.display()
            ))
        })?;
        let timeout = timeout.or_else(|| private.then_some(session::START));
        stream
            .set_read_timeout(timeout)
            .map_err(|e| Failure::unreachable(e.to_string()))?;
        Ok(Self {
            reader: BufReader::new(stream),
            private,
            owner_closed: None,
            startup: None,
            timeout,
        })
    }
    /// Keep one deadline across partial reads and all startup exchanges.
    /// A closed MCP input interrupts a pending wait without losing an earlier
    /// fragment of a JSON reply on a short socket timeout.
    fn private_reply(&mut self) -> Result<String, Failure> {
        use std::io::ErrorKind;
        let until = self
            .startup
            .unwrap_or_else(|| Instant::now() + self.timeout.unwrap_or(session::START));
        let mut bytes = Vec::new();
        loop {
            if let Some(owner) = &self.owner_closed {
                session::check_owner(owner)?;
            }
            let mut left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Failure::timeout("timed out waiting for the game's reply"));
            }
            if self.owner_closed.is_some() {
                left = left.min(Duration::from_millis(200));
            }
            // Windows can keep separate timeouts on cloned socket handles.
            // Set the deadline on the same handle that will do the read.
            self.reader
                .get_ref()
                .set_read_timeout(Some(left))
                .map_err(|e| Failure::unreachable(e.to_string()))?;
            let buf = match self.reader.fill_buf() {
                Ok([]) => return Err(Failure::unreachable("the game closed the connection")),
                Ok(buf) => buf,
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                    continue;
                }
                Err(e) => return Err(Failure::unreachable(e.to_string())),
            };
            let end = buf.iter().position(|&b| b == b'\n');
            let n = end.map_or(buf.len(), |i| i + 1);
            if bytes.len() + n > 16 * 1024 * 1024 {
                return Err(Failure::unreachable("oversized agent reply (16 MiB limit)"));
            }
            bytes.extend_from_slice(&buf[..n]);
            self.reader.consume(n);
            if end.is_some() {
                return String::from_utf8(bytes)
                    .map_err(|_| Failure::unreachable("private endpoint sent invalid UTF-8"));
            }
        }
    }

    /// Send one line and read its JSON reply.
    fn send(&mut self, line: &str) -> Result<Value, Failure> {
        // One line in, one reply out: an embedded break would be a second
        // command whose reply desyncs the next one. Refuse before writing
        // anything, so the connection stays usable.
        if line.contains(['\n', '\r', '\0']) {
            return Err(Failure::usage(
                "a command must be one line, without line breaks",
            ));
        }
        writeln!(self.reader.get_mut(), "{line}")
            .map_err(|e| Failure::unreachable(e.to_string()))?;
        let reply = if self.private {
            self.private_reply()?
        } else {
            let mut reply = String::new();
            let n = self.reader.read_line(&mut reply).map_err(|e| {
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) {
                    Failure::unreachable("timed out waiting for the game's reply (--timeout)")
                } else {
                    Failure::unreachable(e.to_string())
                }
            })?;
            if n == 0 {
                return Err(Failure::unreachable("the game closed the connection"));
            }
            reply
        };
        serde_json::from_str(reply.trim_end()).map_err(|_| {
            if self.private {
                return Failure::unreachable("private endpoint sent invalid JSON");
            }
            Failure {
                reply: json!({ "error": "the game sent a reply that is not JSON", "reply": reply.trim_end() }),
                status: GAME_ERROR,
            }
        })
    }
}

/// Whether a game's protocol (`MAJOR.MINOR.PATCH`) is on the requested line (`MAJOR.MINOR`, or a full version):
/// every part the line names must match. Before 1.0 a patch only adds, so `0.1` takes `0.1.0` and `0.1.4`.
fn on_line(protocol: &str, line: &str) -> bool {
    let game: Vec<&str> = protocol.split('.').collect();
    let want: Vec<&str> = line.split('.').collect();
    want.len() <= game.len() && want.iter().zip(&game).all(|(w, g)| w == g)
}

/// Ask the game `hello` and refuse it unless it speaks `line`. A game without the command
/// (older than protocol 0.1.0) has no protocol line and is refused too.
fn check_api(client: &mut Client, line: &str) -> Result<(), Failure> {
    let refuse = |why: String| Failure {
        reply: json!({ "error": format!("horizon-ctl --api {line}: {why}"), "kind": "api", "wanted": line }),
        status: API_MISMATCH,
    };
    let reply = client.send("hello")?;
    match reply.get("protocol").and_then(Value::as_str) {
        Some(p) if on_line(p, line) => Ok(()),
        Some(p) => Err(refuse(format!(
            "the game speaks control protocol {p}, not the {line} line; use a horizon-ctl built for it (docs/api/agent-control.md)"
        ))),
        None => Err(refuse(
            "the game does not report a control protocol (it predates hello); update the game or drop --api".to_owned(),
        )),
    }
}

/// Whether a game reply reports a failure: an `error` that is present and
/// not JSON null (healthy replies, such as the audio capture ones, carry
/// `"error": null`).
fn reply_has_error(reply: &Value) -> bool {
    matches!(reply.get("error"), Some(error) if !error.is_null())
}

/// Global options and the connection, opened on first use.
pub struct Session {
    pub socket: PathBuf,
    pub timeout: Option<Duration>,
    /// The game's home, where No AI is read (`horizon_core::no_ai`).
    pub home: PathBuf,
    /// `--api LINE`: the protocol line this run speaks; a game on another line is refused.
    pub api: Option<String>,
    client: Option<Client>,
    /// `mcp --paced`: the world stands still between tool calls (`mcp::Session::call`).
    pub paced: bool,
    /// The pause menu `--paced` opened, which the next action closes.
    pub(crate) held: bool,
    exporting: bool,
    /// No fallback to a default endpoint, including before launch and after a crash.
    isolated: bool,
    owned: Option<session::Game>,
    owner_closed: Arc<AtomicBool>,
}

impl Session {
    pub fn new(socket: PathBuf, timeout: Option<Duration>) -> Self {
        Self {
            socket,
            timeout,
            home: horizon_client::logging::game_home(),
            api: None,
            client: None,
            paced: false,
            held: false,
            exporting: false,
            isolated: false,
            owned: None,
            owner_closed: Arc::new(AtomicBool::new(false)),
        }
    }
    /// A failure while No AI is on: every command refuses (help aside).
    pub fn allowed(&self) -> Result<(), Failure> {
        horizon_core::no_ai::check(&self.home).map_err(|_| Failure::denied())
    }
    fn client(&mut self) -> Result<&mut Client, Failure> {
        if self.isolated {
            self.check_child()?;
        }
        if self.client.is_none() {
            let mut client = Client::connect(&self.socket, self.timeout)?;
            if self.isolated {
                client.owner_closed = Some(self.owner_closed.clone());
            }
            if let Some(id) = session::endpoint_id(&self.socket) {
                session::verify(&mut client, id)?;
            }
            if let Some(line) = &self.api {
                check_api(&mut client, line)?;
            }
            self.client = Some(client);
        }
        Ok(self.client.as_mut().unwrap())
    }
    /// Send a line to the game; a reply with a non-null "error" is a failure.
    pub fn game(&mut self, line: &str) -> Result<Value, Failure> {
        let mut result = self.send_game(line);
        if let Some(game) = &mut self.owned {
            game.record(line, &mut result);
        }
        result
    }

    fn send_game(&mut self, line: &str) -> Result<Value, Failure> {
        let result = self.client()?.send(line);
        if result.as_ref().is_err_and(|f| f.status == UNREACHABLE) {
            // Reconnect next time (the game may have restarted).
            self.client = None;
        }
        let reply = result?;
        if line.starts_with("export ")
            && let Some(active) = reply["active"].as_bool()
        {
            self.exporting = active;
        }
        if reply_has_error(&reply) {
            return Err(Failure {
                reply,
                status: GAME_ERROR,
            });
        }
        Ok(reply)
    }

    /// `hunt ID`: walk up to a mob and hit it until it is gone, at most `timeout` seconds.
    fn hunt(&mut self, id: i64, timeout: Duration) -> Result<Value, Failure> {
        let deadline = Instant::now() + timeout;
        let before = self.game("inventory")?;
        let (mut hits, mut seen) = (0, Value::Null);
        loop {
            let near = self.game("entities 48")?;
            let Some(mob) = find_entity(&near, id) else {
                if seen.is_null() {
                    return Err(Failure {
                        reply: json!({
                            "error": format!("no entity {id} within 48 blocks"),
                            "kind": "unknown",
                        }),
                        status: GAME_ERROR,
                    });
                }
                break;
            };
            if mob["health"].as_f64().is_some_and(|h| h <= 0.0) {
                // Dying: it vanishes after its death animation.
                seen = mob;
                break;
            }
            if Instant::now() > deadline {
                return Err(Failure {
                    reply: json!({
                        "error": format!("entity {id} still alive after {} s", timeout.as_secs_f64()),
                        "kind": "timeout",
                        "hits": hits,
                        "entity": mob,
                    }),
                    status: GAME_ERROR,
                });
            }
            seen = mob.clone();
            let pos = &mob["pos"];
            if mob["distance"].as_f64().unwrap_or(f64::MAX) > 2.5 {
                // A path may not exist (water, a fence); try again from wherever this ends.
                let _ = self.game(&format!(
                    "goto {} {} {} --near 1.5 --sprint --timeout 3",
                    pos[0], pos[1], pos[2]
                ));
                continue;
            }
            if self.game(&format!("attack {id}")).is_ok() {
                hits += 1;
                // Let the weapon recharge (a sword needs about 12 ticks).
                self.game("wait 12")?;
            } else {
                let _ = self.game(&format!(
                    "goto {} {} {} --near 0.8 --timeout 2",
                    pos[0], pos[1], pos[2]
                ));
            }
        }
        // Walk over the drops so they are picked up.
        if let Some(pos) = seen["pos"].as_array() {
            let _ = self.game(&format!(
                "goto {} {} {} --near 0.5 --timeout 4",
                pos[0], pos[1], pos[2]
            ));
            self.game("wait 10")?;
        }
        let after = self.game("inventory")?;
        Ok(json!({
            "ok": true,
            "gone": true,
            "hits": hits,
            "last_seen": seen,
            "inventory_change": count_change(&before["counts"], &after["counts"]),
        }))
    }

    /// `collect [RADIUS]`: walk over every dropped item within RADIUS, nearest first.
    fn collect(&mut self, radius: f64) -> Result<Value, Failure> {
        let before = self.game("inventory")?;
        // Only the newest sequence number: events after it are this walk's.
        let mut seq = self.game("events --since 18446744073709551615")?["last"]
            .as_u64()
            .unwrap_or_default();
        let mut tried = Vec::new();
        let mut left = Vec::new();
        // Each item is tried once; one that stays put after a walk is out of reach.
        while let Some(item) = nearest_item(&self.game(&format!("entities {radius}"))?, &tried) {
            let id = item["id"].as_i64().unwrap_or_default();
            tried.push(id);
            let pos = &item["pos"];
            let walk = self.game(&format!(
                "goto {} {} {} --near 0.4 --timeout 4",
                pos[0], pos[1], pos[2]
            ));
            self.game("wait 4")?;
            let near = self.game(&format!("entities {radius}"))?;
            if let Some(mut still) = find_entity(&near, id) {
                if let Err(e) = walk {
                    still["why"] = e.reply["error"].clone();
                }
                left.push(still);
            }
            // Stop when something hurts the player: walking on into a mob,
            // a creeper or lava kills an agent that only reads the reply.
            let events = self.game(&format!("events --since {seq}"))?;
            seq = events["last"].as_u64().unwrap_or(seq);
            let hurt = hurts(&events);
            if !hurt.is_empty() {
                let after = self.game("inventory")?;
                return Err(Failure {
                    reply: json!({
                        "error": "stopped: the player was hurt",
                        "kind": "hurt",
                        "hurt": hurt,
                        "inventory_change": count_change(&before["counts"], &after["counts"]),
                        "left": left,
                    }),
                    status: GAME_ERROR,
                });
            }
        }
        let after = self.game("inventory")?;
        Ok(json!({
            "ok": true,
            "inventory_change": count_change(&before["counts"], &after["counts"]),
            "left": left,
        }))
    }

    /// Run one command (CLI words); Ok(reply) or a failure.
    pub fn run(&mut self, words: &[String]) -> Result<Value, Failure> {
        let mut result = self.run_command(words);
        if let Err(f) = &mut result
            && f.reply["kind"] == "timeout"
            && let Some(game) = &mut self.owned
        {
            game.report(f);
        }
        result
    }

    fn run_command(&mut self, words: &[String]) -> Result<Value, Failure> {
        let Some(name) = words.first().map(String::as_str) else {
            return Err(Failure::usage("no command; try horizon-ctl help"));
        };
        self.allowed()?;
        if words.iter().skip(1).any(|w| w == "--help" || w == "-h") {
            return Err(Failure::usage(
                "use horizon-ctl COMMAND --help outside scripts",
            ));
        }
        let number = |i: usize, what: &str| -> Result<Duration, Failure> {
            let text = words
                .get(i)
                .ok_or_else(|| Failure::usage(format!("missing {what}; usage: {}", usage(name))))?;
            parse_seconds(text).ok_or_else(|| {
                Failure::usage(format!(
                    "{what} must be a number of seconds, at most {MAX_SECONDS}; usage: {}",
                    usage(name)
                ))
            })
        };
        match name {
            "sleep" => {
                thread::sleep(number(1, "SECONDS")?);
                Ok(json!({ "ok": true }))
            }
            "session" if self.isolated => self.start_isolated(&words[1..]),
            "quit" if self.isolated => {
                // Closing the owner pipe queues the normal closing save. Waiting for
                // one last socket reply can race the game's exit on Windows.
                self.check_child()?;
                self.finish_isolated(true)?;
                Ok(json!({ "ok": true }))
            }
            "launch" if self.isolated || session::endpoint_id(&self.socket).is_some() => {
                Err(Failure::usage("use the isolated launch tool"))
            }
            "launch" => {
                let socket = self.socket.clone();
                let wait = words.iter().any(|w| w == "--wait" || w == "--wait-ready");
                let reply = launch::launch(&socket, &words[1..]).map_err(|reply| Failure {
                    status: if reply["kind"] == "usage" {
                        USAGE
                    } else {
                        UNREACHABLE
                    },
                    reply,
                })?;
                if !wait {
                    return Ok(reply);
                }
                let mut ready = self.wait_ready(Duration::from_secs(300))?;
                ready["launch"] = reply;
                Ok(ready)
            }
            "interact-entity" => {
                let id = match words {
                    [_, id] if id.parse::<i64>().is_ok() => id,
                    _ => return Err(Failure::usage(format!("usage: {}", usage(name)))),
                };
                let id: i64 = id.parse().unwrap_or_default();
                let look = self.game(&format!("look-at entity {id}"))?;
                if let Err(error) = aimed_at(&look, id) {
                    return Err(Failure {
                        reply: json!({ "error": error, "target": look["target"] }),
                        status: GAME_ERROR,
                    });
                }
                let before = self.game("inventory")?;
                self.game("mouse right click")?;
                self.game("wait 2")?;
                let after = self.game("inventory")?;
                let mut screen = self.game("screen")?;
                screen["ok"] = json!(true);
                screen["inventory_change"] = count_change(&before["counts"], &after["counts"]);
                Ok(screen)
            }
            "hunt" => {
                let (id, timeout) = match words {
                    [_, id] => (id.parse::<i64>().ok(), Some(Duration::from_secs(30))),
                    [_, id, flag, s] if flag == "--timeout" => {
                        (id.parse::<i64>().ok(), parse_seconds(s))
                    }
                    _ => (None, None),
                };
                let (Some(id), Some(timeout)) = (id, timeout) else {
                    return Err(Failure::usage(format!("usage: {}", usage(name))));
                };
                self.hunt(id, timeout)
            }
            "collect" => match words {
                [_] => self.collect(8.0),
                [_, r] if r.parse::<f64>().is_ok_and(|r| r > 0.0) => {
                    self.collect(r.parse().unwrap_or(8.0))
                }
                _ => Err(Failure::usage(format!("usage: {}", usage(name)))),
            },
            "hold" => {
                let (key, seconds) = match words {
                    [_, key, _] => (key.clone(), number(2, "SECONDS")?),
                    _ => return Err(Failure::usage(format!("usage: {}", usage(name)))),
                };
                // The duration is checked before the key goes down: a refusal
                // later would leave it pressed.
                self.game(&format!("key {key} down"))?;
                thread::sleep(seconds);
                self.game(&format!("key {key} up"))
            }
            "logs" if session::endpoint_id(&self.socket).is_some() => {
                let home = self.socket.with_file_name("game");
                horizon_core::no_ai::check(&home).map_err(|_| Failure::denied())?;
                logs(&home, &words[1..])
            }
            "logs" => logs(self.log_home()?, &words[1..]),
            "wait-ready" => {
                let limit = if words.len() > 1 {
                    number(1, "SECONDS")?
                } else {
                    Duration::from_secs(120)
                };
                self.wait_ready(limit)
            }
            "help" if words.get(1).is_some_and(|w| w == "--game") => self.game("help"),
            _ => {
                let mut words = words.to_vec();
                if let Some(cmd) = commands::find(name) {
                    if cmd.local {
                        return Err(Failure::usage(format!(
                            "{name} runs only as horizon-ctl {name}, not inside a script"
                        )));
                    }
                    if let Some(wire) = cmd.wire {
                        words.splice(0..1, wire.split(' ').map(str::to_owned));
                    }
                }
                if let [audio, record, start, path @ ..] = words.as_slice()
                    && audio == "audio"
                    && record == "record"
                    && start == "start"
                {
                    validate_audio_path(&path.join(" "))?;
                }
                absolute_paths(&mut words);
                self.game(&words.join(" "))
            }
        }
    }

    fn wait_ready(&mut self, limit: Duration) -> Result<Value, Failure> {
        let deadline = Instant::now() + limit;
        loop {
            let status = self.game("status")?;
            if world_ready(&status) {
                return Ok(status);
            }
            if Instant::now() > deadline {
                let mut reply = json!({ "error": format!("not ready after {} seconds", limit.as_secs_f64()), "status": status });
                if self.isolated || session::endpoint_id(&self.socket).is_some() {
                    reply["kind"] = json!("timeout");
                }
                return Err(Failure {
                    reply,
                    status: GAME_ERROR,
                });
            }
            thread::sleep(Duration::from_millis(250));
        }
    }
}

/// The longest wait a command takes, in seconds (a year): `Duration` can't hold
/// every `f64` a number parses to (`inf`, `1e30`), and a longer wait is a typo.
const MAX_SECONDS: u64 = 365 * 24 * 3600;

/// `text` as a wait: a number of seconds (below 0 counts as 0), or None when it
/// isn't a finite number of at most `MAX_SECONDS`.
fn parse_seconds(text: &str) -> Option<Duration> {
    // NaN and -inf would pass `max(0.0)` as 0, so they are refused first.
    let seconds = text.parse::<f64>().ok().filter(|s| s.is_finite())?;
    Duration::try_from_secs_f64(seconds.max(0.0))
        .ok()
        .filter(|d| d.as_secs() <= MAX_SECONDS)
}

/// Whether `status` says a world has arrived: the player is in it, no chunk
/// work waits here (`pending_chunks`), it holds the columns its render
/// distance's view has (`view_chunks`), and the terrain has settled
/// (`terrain_loading`: the view's outermost columns, generation, meshes,
/// uploads or the server's backlog). A server sends a view's columns nearest
/// first, so `pending_chunks` alone reads 0 while most of them are unsent.
fn world_ready(status: &Value) -> bool {
    !status["player"].is_null()
        && status["pending_chunks"] == 0
        && status["server"]["loaded"] != false
        && !status["terrain_loading"].as_bool().unwrap_or(false)
        && status["chunks"].as_u64().unwrap_or(0)
            >= horizon_client::benchmark::view_chunks(
                status["render_distance"].as_u64().unwrap_or(0),
            )
}

/// Whether `look` (a `look-at entity` reply) put entity `id` under the crosshair; if not,
/// what is there instead, so a right click is not spent on a tree or the air.
fn aimed_at(look: &Value, id: i64) -> Result<(), String> {
    let target = &look["target"];
    let entity = &target["entity"];
    if entity["id"].as_i64() == Some(id) {
        return Ok(());
    }
    Err(if let Some(other) = entity["id"].as_i64() {
        format!(
            "entity {id} is not under the crosshair: {} {other} is in the way",
            entity["type"].as_str().unwrap_or("an entity")
        )
    } else if let Some(block) = target["block"]["block"].as_str() {
        format!(
            "entity {id} is not under the crosshair: {block} at {} is in the way",
            target["block"]["pos"]
        )
    } else {
        format!("entity {id} is not under the crosshair: it is out of reach or moved; walk closer")
    })
}

/// The entity `id` in an `entities` reply.
fn find_entity(reply: &Value, id: i64) -> Option<Value> {
    reply["entities"]
        .as_array()?
        .iter()
        .find(|e| e["id"].as_i64() == Some(id))
        .cloned()
}

/// The nearest dropped item in an `entities` reply (nearest first) whose id is not in `skip`.
fn nearest_item(reply: &Value, skip: &[i64]) -> Option<Value> {
    reply["entities"]
        .as_array()?
        .iter()
        .find(|e| e["kind"] == "item" && !e["id"].as_i64().is_some_and(|id| skip.contains(&id)))
        .cloned()
}

/// The `hurt` events in an `events` reply.
fn hurts(reply: &Value) -> Vec<Value> {
    let events = reply["events"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    events
        .iter()
        .filter(|e| e["event"] == "hurt")
        .cloned()
        .collect()
}

/// Item counts that changed from `before` to `after` (`inventory` replies' `counts`).
fn count_change(before: &Value, after: &Value) -> Value {
    let empty = serde_json::Map::new();
    let (before, after) = (
        before.as_object().unwrap_or(&empty),
        after.as_object().unwrap_or(&empty),
    );
    let mut change = serde_json::Map::new();
    for item in before.keys().chain(after.keys()) {
        let n =
            |m: &serde_json::Map<String, Value>| m.get(item).and_then(Value::as_i64).unwrap_or(0);
        let delta = n(after) - n(before);
        if delta != 0 {
            change.insert(item.clone(), json!(delta));
        }
    }
    Value::Object(change)
}

/// `logs [--lines N] [--crash]` for the game in `home`: the reply's `text` is the log's last
/// lines or the report.
fn logs(home: &Path, words: &[String]) -> Result<Value, Failure> {
    use horizon_client::logging;
    let mut lines = 100;
    let mut crash = false;
    let mut it = words.iter();
    while let Some(word) = it.next() {
        match word.as_str() {
            "--crash" => crash = true,
            "--lines" => {
                lines = it
                    .next()
                    .and_then(|n| n.parse::<usize>().ok())
                    .filter(|&n| n > 0)
                    .ok_or_else(|| Failure::usage("--lines takes a number above 0"))?;
            }
            other => {
                return Err(Failure::usage(format!(
                    "unknown argument {other}; usage: {}",
                    usage("logs")
                )));
            }
        }
    }
    let missing = |what: String| Failure {
        reply: json!({ "error": what }),
        status: GAME_ERROR,
    };
    if crash {
        let path = logging::newest_crash_report(home).ok_or_else(|| {
            missing(format!(
                "no crash report in {}",
                logging::crash_reports_dir(home).display()
            ))
        })?;
        let text = std::fs::read_to_string(&path)
            .map_err(|e| missing(format!("{}: {e}", path.display())))?;
        return Ok(json!({ "path": path, "text": text }));
    }
    let path = logging::logs_dir(home).join("latest.log");
    let tail =
        logging::tail(&path, lines).map_err(|e| missing(format!("{}: {e}", path.display())))?;
    Ok(json!({ "path": path, "text": tail.join("\n") + "\n" }))
}

fn usage(name: &str) -> String {
    commands::find(name).map_or_else(|| name.to_owned(), |c| format!("horizon-ctl {}", c.usage))
}

fn validate_audio_path(path: &str) -> Result<(), Failure> {
    if path.is_empty() || path.contains(['\n', '\r', '\0']) {
        return Err(Failure::usage(
            "usage: audio record start PATH (a nonempty path without line breaks)",
        ));
    }
    Ok(())
}

/// Paths are written by the game process: make them absolute here.
fn absolute_paths(words: &mut Vec<String>) {
    let Ok(cwd) = std::env::current_dir() else {
        return;
    };
    match words.first().map(String::as_str) {
        Some("screenshot") => {
            let index = if words.get(1).is_some_and(|s| s == "--after-input") {
                3
            } else {
                1
            };
            if let Some(path) = words.get_mut(index) {
                *path = cwd.join(&*path).display().to_string();
            }
        }
        // The flags go first, then `--` and the path: the game reads the rest of the line after
        // `--` as the path, whatever it holds (` --size` in a folder's name too).
        Some("panorama") if words.len() > 1 => {
            let path = cwd.join(words.remove(1)).display().to_string();
            words.push("--".to_owned());
            words.push(path);
        }
        Some("screenshot-sequence") => {
            if let Some(path) = words.get_mut(3) {
                *path = cwd.join(&*path).display().to_string();
            }
        }
        // `audio record start PATH`: the rest of the line is the path, spaces
        // included, so collapse it to one absolute argument here.
        Some("audio") if words.len() > 3 && words[1] == "record" && words[2] == "start" => {
            let path = cwd.join(words[3..].join(" ")).display().to_string();
            words.truncate(3);
            words.push(path);
        }
        // `repro-export [NAME] [PATH]`: the second positional is the zip.
        Some("repro-export") => {
            if let Some(path) = words.get_mut(2)
                && (path.contains('/') || path.ends_with(".zip"))
            {
                *path = cwd.join(&*path).display().to_string();
            }
        }
        _ => {}
    }
}

/// Split a script line like a shell: quotes keep spaces, backslash escapes.
pub fn split_line(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => word.push(chars.next().unwrap_or('\\')),
            (Some(_), c) => word.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                in_word = true;
            }
            (None, '\\') => {
                word.push(chars.next().unwrap_or('\\'));
                in_word = true;
            }
            (None, '#') if !in_word => break,
            (None, c) if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            (None, c) => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        return Err("unterminated quote".into());
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

fn print(value: &Value, pretty: bool) {
    let text = if pretty {
        serde_json::to_string_pretty(value).unwrap_or_default()
    } else {
        value.to_string()
    };
    println!("{text}");
}

/// Run a script; the exit status of the first failure (or the last one with --keep-going).
fn script(session: &mut Session, reader: impl BufRead, keep_going: bool, pretty: bool) -> u8 {
    let mut status = 0;
    for (n, line) in reader.lines().enumerate() {
        // Only a line that isn't UTF-8 has lines after it; any other error comes back for good.
        let ended = matches!(&line, Err(e) if e.kind() != std::io::ErrorKind::InvalidData);
        let words = line.map_err(|e| e.to_string());
        let words = match words.and_then(|line| split_line(&line)) {
            Ok(w) if w.is_empty() => continue,
            Ok(w) => w,
            Err(e) => {
                print(
                    &json!({ "error": e, "kind": "usage", "line": n + 1 }),
                    pretty,
                );
                status = USAGE;
                if keep_going && !ended {
                    continue;
                }
                break;
            }
        };
        match session.run(&words) {
            Ok(reply) => print(&reply, pretty),
            Err(mut f) => {
                f.reply["line"] = json!(n + 1);
                print(&f.reply, pretty);
                status = f.status;
                if !keep_going || f.status == UNREACHABLE {
                    break;
                }
            }
        }
    }
    status
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut socket = None;
    let mut timeout = None;
    let mut pretty = false;
    let mut api: Option<String> = None;
    // Global options before the command.
    loop {
        match args.first().map(String::as_str) {
            Some("--socket") if args.len() >= 2 => {
                socket = Some(PathBuf::from(args.remove(1)));
                args.remove(0);
            }
            Some("--timeout") if args.len() >= 2 => {
                let Some(s) = parse_seconds(&args[1]) else {
                    print(
                        &json!({ "error": format!("--timeout takes seconds, at most {MAX_SECONDS}"), "kind": "usage" }),
                        false,
                    );
                    return ExitCode::from(USAGE);
                };
                timeout = Some(s.max(Duration::from_millis(1)));
                args.drain(0..2);
            }
            Some("--api") if args.len() >= 2 => {
                api = Some(args[1].clone());
                args.drain(0..2);
            }
            Some("--pretty") => {
                pretty = true;
                args.remove(0);
            }
            _ => break,
        }
    }
    if let Some(line) = &api {
        let valid = !line.is_empty()
            && line.split('.').count() <= 3
            && line
                .split('.')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
        if !valid {
            print(
                &json!({ "error": "--api takes a protocol line such as 0.1", "kind": "usage" }),
                false,
            );
            return ExitCode::from(USAGE);
        }
    }
    let name = args.first().cloned();
    let isolated = name.as_deref() == Some("session")
        || (name.as_deref() == Some("mcp") && args[1..].iter().any(|a| a == "--isolated"));
    let explicit_socket = socket.is_some();
    let socket = socket.unwrap_or_else(|| {
        if isolated {
            PathBuf::new()
        } else {
            horizon_client::control::default_path()
        }
    });
    let mut session = Session::new(socket, timeout);
    session.api = api;
    let status = match name.as_deref() {
        None | Some("-h" | "--help") => {
            print!("{}", commands::overview());
            0
        }
        Some("help") if args.get(1).is_some_and(|a| a == "--markdown") => {
            print!("{}", commands::markdown());
            0
        }
        Some("help") if args.get(1).is_none_or(|a| a != "--game") => match args.get(1) {
            None => {
                print!("{}", commands::overview());
                0
            }
            Some(c) => match commands::find(c) {
                Some(cmd) => {
                    print!("{}", commands::detail(cmd));
                    0
                }
                None => {
                    print(
                        &json!({ "error": format!("unknown command {c}; horizon-ctl help lists them, horizon-ctl help --game lists the game's own"), "kind": "usage" }),
                        pretty,
                    );
                    USAGE
                }
            },
        },
        Some(c) if args.len() == 2 && matches!(args[1].as_str(), "--help" | "-h") => {
            match commands::find(c) {
                Some(cmd) => {
                    print!("{}", commands::detail(cmd));
                    0
                }
                None => {
                    print(
                        &json!({ "error": format!("no help for {c}; horizon-ctl help --game lists the game's own commands"), "kind": "usage" }),
                        pretty,
                    );
                    USAGE
                }
            }
        }
        Some("mcp")
            if args[1..]
                .iter()
                .any(|a| !matches!(a.as_str(), "--isolated" | "--paced")) =>
        {
            eprintln!("usage: horizon-ctl mcp [--paced] [--isolated]");
            USAGE
        }
        Some("session" | "mcp") if explicit_socket && isolated => {
            print(
                &Failure::usage("an isolated session creates its own endpoint; remove --socket")
                    .reply,
                pretty,
            );
            USAGE
        }
        Some("session") => {
            session.isolated = true;
            match session.run(&args).and_then(|info| {
                print(&info, pretty);
                let _ = std::io::stdout().flush();
                session.finish_isolated(false)
            }) {
                Ok(()) => 0,
                Err(f) => {
                    print(&f.reply, pretty);
                    f.status
                }
            }
        }
        Some("mcp") if session.allowed().is_err() => {
            eprintln!("horizon-ctl mcp: {}", horizon_core::no_ai::REFUSAL);
            DENIED
        }
        Some("mcp") => {
            session.isolated = isolated;
            session.paced = args[1..].iter().any(|a| a == "--paced");
            match mcp::serve(&mut session) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("horizon-ctl mcp: {e}");
                    UNREACHABLE
                }
            }
        }
        // The original form: stdin, keep going after errors.
        Some("-") => script(&mut session, std::io::stdin().lock(), true, pretty),
        Some("script") => {
            let keep_going = args.iter().any(|a| a == "--keep-going");
            match args.iter().skip(1).find(|a| !a.starts_with("--")) {
                Some(file) if file != "-" => match std::fs::File::open(file) {
                    Ok(f) => script(&mut session, BufReader::new(f), keep_going, pretty),
                    Err(e) => {
                        print(
                            &json!({ "error": format!("{file}: {e}"), "kind": "usage" }),
                            pretty,
                        );
                        USAGE
                    }
                },
                _ => script(&mut session, std::io::stdin().lock(), keep_going, pretty),
            }
        }
        // Text for people; scripts and MCP get the JSON reply.
        Some("logs") => match session.run(&args) {
            Ok(reply) => {
                print!("{}", reply["text"].as_str().unwrap_or_default());
                0
            }
            Err(f) => {
                print(&f.reply, pretty);
                f.status
            }
        },
        Some(_) => match session.run(&args) {
            Ok(reply) => {
                print(&reply, pretty);
                0
            }
            Err(f) => {
                print(&f.reply, pretty);
                f.status
            }
        },
    };
    ExitCode::from(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_reply_uses_the_startup_deadline_and_stops_on_owner_eof() {
        use std::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stream = Stream::Tcp(TcpStream::connect(listener.local_addr().unwrap()).unwrap());
        let (mut peer, _) = listener.accept().unwrap();
        let closed = Arc::new(AtomicBool::new(false));
        let mut client = Client {
            reader: BufReader::new(stream),
            private: true,
            owner_closed: Some(closed.clone()),
            startup: Some(Instant::now()),
            timeout: Some(Duration::from_secs(5)),
        };
        assert_eq!(client.private_reply().unwrap_err().reply["kind"], "timeout");
        client.startup = None;
        peer.write_all(b"partial").unwrap();
        let (done, wait) = std::sync::mpsc::channel();
        let signal = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            closed.store(true, std::sync::atomic::Ordering::Release);
            // Bound a regression even if the socket never times out. A read
            // woken by this EOF must fail the owner-disconnect assertion.
            let _ = wait.recv_timeout(Duration::from_secs(2));
            drop(peer);
        });
        let err = client.private_reply().unwrap_err();
        let _ = done.send(());
        signal.join().unwrap();
        assert_eq!(err.reply["error"], "isolated MCP owner disconnected");
    }

    #[test]
    fn wait_ready_waits_for_the_view_s_chunks_and_terrain_to_settle() {
        let status = |chunks: u64, pending: u64, loading: bool| {
            json!({
                "player": {"position": [0.0, 64.0, 0.0]},
                "pending_chunks": pending,
                "server": {"loaded": true},
                "render_distance": 12,
                "chunks": chunks,
                "terrain_loading": loading,
            })
        };
        // A brand-new world: nothing is queued here yet, the server is still
        // sending the view (76 of 3725 columns in the issue's runs).
        assert!(!world_ready(&status(0, 0, false)));
        assert!(
            !world_ready(&status(360, 0, false)),
            "below view_chunks(12)"
        );
        // The view's columns are in, but their meshes and uploads are not.
        assert!(!world_ready(&status(400, 0, true)));
        assert!(!world_ready(&status(400, 1, false)));
        // Nothing is left: the world is ready.
        assert!(world_ready(&status(400, 0, false)));
        // A game before `terrain_loading` existed is judged by its columns and queue.
        let mut old = status(400, 0, false);
        old.as_object_mut().unwrap().remove("terrain_loading");
        assert!(world_ready(&old));
        // No player, or a player the server has not loaded, is not ready.
        assert!(!world_ready(&json!({
            "pending_chunks": 0, "chunks": 400, "render_distance": 12, "server": {"loaded": true},
        })));
        let mut unloaded = status(400, 0, false);
        unloaded["server"]["loaded"] = json!(false);
        assert!(!world_ready(&unloaded));
    }

    #[test]
    fn aimed_at_names_what_is_under_the_crosshair_instead() {
        let on = json!({ "target": { "entity": { "id": 91, "type": "minecraft:sheep" } } });
        assert_eq!(aimed_at(&on, 91), Ok(()));
        let sheep = aimed_at(&on, 107).unwrap_err();
        assert!(
            sheep.contains("minecraft:sheep 91 is in the way"),
            "{sheep}"
        );
        let log = json!({
            "target": { "block": { "block": "minecraft:oak_log", "pos": [1, 2, 3] } }
        });
        let log = aimed_at(&log, 91).unwrap_err();
        assert!(
            log.contains("minecraft:oak_log at [1,2,3] is in the way"),
            "{log}"
        );
        let nothing = aimed_at(&json!({ "target": null }), 91).unwrap_err();
        assert!(nothing.contains("walk closer"), "{nothing}");
    }

    #[test]
    fn find_entity_picks_the_id_out_of_an_entities_reply() {
        let near = json!({ "entities": [{ "id": 3 }, { "id": 90, "type": "minecraft:chicken" }] });
        assert_eq!(find_entity(&near, 90).unwrap()["type"], "minecraft:chicken");
        assert!(find_entity(&near, 7).is_none());
        assert!(find_entity(&json!({}), 90).is_none());
    }

    #[test]
    fn hurts_keeps_only_hurt_events() {
        let reply = json!({ "events": [
            { "event": "item", "seq": 1 },
            { "event": "hurt", "amount": 3.0, "seq": 2 },
            { "event": "heal", "seq": 3 },
        ], "last": 3 });
        assert_eq!(
            hurts(&reply),
            vec![json!({ "event": "hurt", "amount": 3.0, "seq": 2 })]
        );
        assert!(hurts(&json!({})).is_empty());
    }

    #[test]
    fn nearest_item_skips_mobs_and_items_already_tried() {
        let near = json!({ "entities": [
            { "id": 1, "kind": "mob" },
            { "id": 2, "kind": "item" },
            { "id": 3, "kind": "item" },
        ] });
        assert_eq!(nearest_item(&near, &[]).unwrap()["id"], 2);
        assert_eq!(nearest_item(&near, &[2]).unwrap()["id"], 3);
        assert!(nearest_item(&near, &[2, 3]).is_none());
    }

    #[test]
    fn count_change_keeps_only_items_whose_count_moved() {
        let before = json!({ "minecraft:shears": 1, "minecraft:white_wool": 1 });
        let after = json!({
            "minecraft:shears": 1, "minecraft:white_wool": 3, "minecraft:stick": 2
        });
        assert_eq!(
            count_change(&before, &after),
            json!({ "minecraft:white_wool": 2, "minecraft:stick": 2 })
        );
        assert_eq!(count_change(&after, &before)["minecraft:stick"], json!(-2));
    }

    #[test]
    fn logs_reads_the_end_of_latest_log_and_the_newest_crash_report() {
        let home = std::env::temp_dir().join(format!("horizon-ctl-logs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let words = |s: &str| -> Vec<String> { s.split_whitespace().map(String::from).collect() };
        let failure = logs(&home, &words("")).unwrap_err();
        assert!(
            failure.reply["error"]
                .as_str()
                .unwrap()
                .contains("latest.log")
        );
        std::fs::create_dir_all(home.join("logs")).unwrap();
        let text: String = (1..=150)
            .map(|i| format!("[10:00:00] [Render thread/INFO]: line {i}\n"))
            .collect();
        std::fs::write(home.join("logs/latest.log"), text).unwrap();
        let reply = logs(&home, &words("")).unwrap();
        let tail = reply["text"].as_str().unwrap();
        assert_eq!(tail.lines().count(), 100);
        assert!(tail.starts_with("[10:00:00] [Render thread/INFO]: line 51\n"));
        assert!(tail.ends_with("line 150\n"));
        let reply = logs(&home, &words("--lines 2")).unwrap();
        assert_eq!(
            reply["text"],
            "[10:00:00] [Render thread/INFO]: line 149\n[10:00:00] [Render thread/INFO]: line 150\n"
        );
        assert_eq!(logs(&home, &words("--lines 0")).unwrap_err().status, USAGE);
        assert_eq!(logs(&home, &words("--tail")).unwrap_err().status, USAGE);
        assert!(logs(&home, &words("--crash")).is_err());
        std::fs::create_dir_all(home.join("crash-reports")).unwrap();
        std::fs::write(
            home.join("crash-reports/crash-2026-10-13_10.00.00-client.txt"),
            "old",
        )
        .unwrap();
        std::fs::write(
            home.join("crash-reports/crash-2026-10-14_10.00.00-client.txt"),
            "new",
        )
        .unwrap();
        let reply = logs(&home, &words("--crash")).unwrap();
        assert_eq!(reply["text"], "new");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn seconds_are_finite_and_bounded() {
        assert_eq!(parse_seconds("1.5"), Some(Duration::from_millis(1500)));
        assert_eq!(parse_seconds("-3"), Some(Duration::ZERO));
        for bad in ["inf", "-inf", "NaN", "1e30", "31536001", "x", ""] {
            assert_eq!(parse_seconds(bad), None, "{bad}");
        }
    }

    /// A mob that was never there isn't one that was killed.
    #[cfg(unix)]
    #[test]
    fn hunt_refuses_an_id_no_entity_has() {
        let (path, game) = fake_game("hunt-none", r#"{"ok":true,"counts":{},"entities":[]}"#);
        let mut s = Session::new(path.clone(), Some(Duration::from_secs(5)));
        s.home = std::env::temp_dir().join("horizon-ctl-hunt-no-home");
        let f = s
            .run(&["hunt".to_owned(), "90".to_owned()])
            .expect_err("no entity has the id 90");
        assert_eq!(f.status, GAME_ERROR, "{}", f.reply);
        assert_eq!(f.reply["kind"], "unknown", "{}", f.reply);
        drop(s);
        game.join().unwrap();
        let _ = std::fs::remove_file(path);
    }

    /// A line that can't be read fails the script: the commands after it never run.
    #[test]
    fn a_script_line_that_is_not_utf_8_is_an_error() {
        let mut s = Session::new(PathBuf::from("/nonexistent"), None);
        // The developer's own game home may have No AI on.
        s.home = std::env::temp_dir().join("horizon-ctl-script-no-home");
        let lines: &[u8] = b"# Caf\xe9\nchat hi\n";
        assert_eq!(script(&mut s, lines, false, false), USAGE);
        // With --keep-going the next command is tried: here there is no game to take it.
        assert_eq!(script(&mut s, lines, true, false), UNREACHABLE);
    }

    /// A bad duration is a usage error before any key goes down: the key would stay pressed.
    #[cfg(unix)]
    #[test]
    fn hold_with_a_bad_duration_presses_no_key() {
        let (path, game) = fake_game("hold-bad", r#"{"ok":true}"#);
        let home = std::env::temp_dir().join(format!("horizon-ctl-hold-{}", std::process::id()));
        let mut s = Session::new(path.clone(), Some(Duration::from_secs(5)));
        s.home = home;
        for bad in ["inf", "1e30"] {
            let f = s
                .run(&["hold".to_owned(), "w".to_owned(), bad.to_owned()])
                .unwrap_err();
            assert_eq!(f.status, USAGE, "{bad}");
        }
        drop(s);
        // The fake game waits for a connection; give it one so it can report what it got.
        drop(std::os::unix::net::UnixStream::connect(&path).unwrap());
        assert!(game.join().unwrap().is_empty());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn script_lines_split_like_a_shell() {
        assert_eq!(
            split_line("goto 1 2 3 --near 2").unwrap(),
            ["goto", "1", "2", "3", "--near", "2"]
        );
        assert_eq!(
            split_line("click-button \"Create New World\"").unwrap(),
            ["click-button", "Create New World"]
        );
        assert_eq!(
            split_line("type 'it''s'  # comment").unwrap(),
            ["type", "its"]
        );
        assert_eq!(split_line("chat a\\ b").unwrap(), ["chat", "a b"]);
        assert_eq!(split_line("chat issue#4").unwrap(), ["chat", "issue#4"]);
        assert!(split_line("   # only a comment").unwrap().is_empty());
        assert!(split_line("type \"open").is_err());
    }

    /// A fake game on a Unix socket: answers every line with `reply`, records the lines it got.
    #[cfg(unix)]
    fn fake_game(
        name: &str,
        reply: &'static str,
    ) -> (PathBuf, std::thread::JoinHandle<Vec<String>>) {
        fake_game_with(name, move |_| reply)
    }

    #[cfg(unix)]
    pub(super) fn fake_game_with(
        name: &str,
        reply: impl Fn(&str) -> &'static str + Send + 'static,
    ) -> (PathBuf, std::thread::JoinHandle<Vec<String>>) {
        let path = std::env::temp_dir().join(format!("hctl-{name}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut lines = Vec::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut out = stream;
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                let command = line.trim_end();
                writeln!(out, "{}", reply(command)).unwrap();
                lines.push(command.to_owned());
                line.clear();
            }
            lines
        });
        (path, handle)
    }

    #[cfg(unix)]
    fn api_session(path: &Path, api: &str) -> Session {
        let mut s = Session::new(path.to_owned(), Some(Duration::from_secs(5)));
        s.home = std::env::temp_dir().join("horizon-ctl-api-no-home");
        s.api = Some(api.to_owned());
        s
    }

    #[test]
    fn api_line_matches_whole_parts() {
        assert!(on_line("0.1.0", "0.1"));
        assert!(on_line("0.1.4", "0.1"));
        assert!(on_line("0.1.0", "0.1.0"));
        assert!(!on_line("0.1.0", "0.1.1"));
        assert!(!on_line("0.2.0", "0.1"));
        assert!(!on_line("0.10.0", "0.1"));
        assert!(!on_line("1.0.0", "0"));
        assert!(!on_line("0.1", "0.1.0"));
    }

    #[cfg(unix)]
    #[test]
    fn api_accepts_a_game_on_the_line() {
        let (path, game) = fake_game(
            "match",
            r#"{"protocol":"0.1.0","release":"x","features":[]}"#,
        );
        let mut s = api_session(&path, "0.1");
        let reply = s.game("hello").unwrap();
        assert_eq!(reply["protocol"], "0.1.0");
        drop(s);
        // hello for the check, then the caller's own line.
        assert_eq!(game.join().unwrap(), ["hello", "hello"]);
        let _ = std::fs::remove_file(path);
    }

    #[cfg(unix)]
    #[test]
    fn api_refuses_a_game_on_another_line() {
        let (path, game) = fake_game(
            "mismatch",
            r#"{"protocol":"0.2.0","release":"x","features":[]}"#,
        );
        let mut s = api_session(&path, "0.1");
        let f = s.game("state").unwrap_err();
        assert_eq!(f.status, API_MISMATCH);
        assert_eq!(f.reply["kind"], "api");
        let message = f.reply["error"].as_str().unwrap();
        assert!(
            message.contains("0.2.0") && message.contains("0.1"),
            "{message}"
        );
        drop(s);
        // The refused command never reached the game.
        assert_eq!(game.join().unwrap(), ["hello"]);
        let _ = std::fs::remove_file(path);
    }

    #[cfg(unix)]
    #[test]
    fn api_refuses_a_game_with_no_protocol_line() {
        let (path, game) = fake_game("old", r#"{"error":"unknown command hello"}"#);
        let mut s = api_session(&path, "0.1");
        let f = s.game("state").unwrap_err();
        assert_eq!(f.status, API_MISMATCH);
        assert!(
            f.reply["error"]
                .as_str()
                .unwrap()
                .contains("predates hello")
        );
        drop(s);
        assert_eq!(game.join().unwrap(), ["hello"]);
        let _ = std::fs::remove_file(path);
    }

    #[cfg(unix)]
    #[test]
    fn without_api_the_game_is_not_asked_hello() {
        let (path, game) = fake_game("noapi", r#"{"ok":true}"#);
        let mut s = Session::new(path.clone(), Some(Duration::from_secs(5)));
        s.game("state").unwrap();
        drop(s);
        assert_eq!(game.join().unwrap(), ["state"]);
        let _ = std::fs::remove_file(path);
    }

    #[cfg(unix)]
    #[test]
    fn a_line_break_never_reaches_the_game() {
        // Defense in depth behind the MCP argument checks: whatever built
        // the line (a script word, a path), an embedded break would be a
        // second command on the line-framed socket.
        let (path, game) = fake_game("inject", r#"{"ok":true}"#);
        let mut s = Session::new(path.clone(), Some(Duration::from_secs(5)));
        for line in ["chat hi\nquit", "chat hi\rquit", "chat hi\0quit"] {
            let f = s.game(line).unwrap_err();
            assert_eq!(f.status, USAGE, "{line:?}");
        }
        // Nothing was written, so the connection is still in sync.
        s.game("state").unwrap();
        drop(s);
        assert_eq!(game.join().unwrap(), ["state"]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn unreachable_games_fail_with_status_3() {
        let home =
            std::env::temp_dir().join(format!("horizon-ctl-unreachable-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let mut s = Session::new(home.join("nobody.sock"), None);
        s.home = home.clone();
        let f = s.run(&["state".to_owned()]).unwrap_err();
        assert_eq!(f.status, UNREACHABLE);
        assert_eq!(f.reply["kind"], "connection");
        let f = s.run(&["sleep".to_owned(), "x".to_owned()]).unwrap_err();
        assert_eq!(f.status, USAGE);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn no_ai_refuses_every_command() {
        let home = std::env::temp_dir().join(format!("horizon-ctl-no-ai-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut s = Session::new(std::env::temp_dir().join("horizon-ctl-nobody.sock"), None);
        s.home = home.clone();
        assert_eq!(
            s.run(&["state".to_owned()]).unwrap_err().status,
            UNREACHABLE
        );
        horizon_core::no_ai::set(&home, true).unwrap();
        for words in [vec!["state"], vec!["logs"], vec!["launch", "--world", "A"]] {
            let words: Vec<String> = words.into_iter().map(str::to_owned).collect();
            let f = s.run(&words).unwrap_err();
            assert_eq!(f.status, DENIED, "{words:?}");
            assert_eq!(f.reply["kind"], "denied");
            assert_eq!(f.reply["error"], horizon_core::no_ai::REFUSAL);
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_null_error_is_not_a_failure() {
        assert!(!reply_has_error(&json!({ "error": null, "ok": true })));
        assert!(!reply_has_error(&json!({ "ok": true })));
        assert!(reply_has_error(&json!({ "error": "boom" })));
        assert!(reply_has_error(&json!({ "error": { "code": 1 } })));
    }

    #[test]
    fn screenshot_paths_become_absolute() {
        let mut words = vec!["screenshot".to_owned(), "a.png".to_owned()];
        absolute_paths(&mut words);
        assert!(Path::new(&words[1]).is_absolute());
        let mut words = ["screenshot-sequence", "64", "50", "a.png"]
            .map(str::to_owned)
            .to_vec();
        absolute_paths(&mut words);
        assert!(Path::new(&words[3]).is_absolute());
        assert_eq!(words[1..3], ["64", "50"]);
        let mut words = ["panorama", "a.png", "--size", "64"]
            .map(str::to_owned)
            .to_vec();
        absolute_paths(&mut words);
        assert_eq!(words[1..4], ["--size", "64", "--"]);
        assert!(Path::new(&words[4]).is_absolute());
        let mut words = ["panorama", "a --b.png"].map(str::to_owned).to_vec();
        absolute_paths(&mut words);
        assert_eq!(words[1], "--");
        assert!(words[2].ends_with("a --b.png"));
        // `audio record start PATH`: one word, a space inside one word, and a
        // space across words (the socket keeps the raw path remainder).
        for (given, want) in [
            (vec!["audio", "record", "start", "take.wav"], "take.wav"),
            (
                vec!["audio", "record", "start", "my  take.wav "],
                "my  take.wav ",
            ),
            (
                vec!["audio", "record", "start", "my take.wav"],
                "my take.wav",
            ),
            (
                vec!["audio", "record", "start", "my", "take.wav"],
                "my take.wav",
            ),
        ] {
            let mut words: Vec<String> = given.into_iter().map(str::to_owned).collect();
            absolute_paths(&mut words);
            assert_eq!(words.len(), 4, "{words:?}");
            assert_eq!(words[..3], ["audio", "record", "start"]);
            assert!(Path::new(&words[3]).is_absolute(), "{}", words[3]);
            assert!(words[3].ends_with(want), "{}", words[3]);
        }
        for invalid in ["", "take\n.wav", "take\r.wav", "take\0.wav"] {
            assert_eq!(validate_audio_path(invalid).unwrap_err().status, USAGE);
        }
        // The other audio forms carry no path and stay untouched.
        for given in [vec!["audio", "status"], vec!["audio", "record", "stop"]] {
            let mut words: Vec<String> = given.iter().map(|s| s.to_string()).collect();
            absolute_paths(&mut words);
            let expected: Vec<String> = given.iter().map(|s| s.to_string()).collect();
            assert_eq!(words, expected);
        }
    }
}
