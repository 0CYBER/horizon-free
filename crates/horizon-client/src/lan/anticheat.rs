//! The anticheat on a dedicated server's hub (docs/anticheat.md): the checks run where the hub handles
//! what players send, and a flag is carried out here (send back, alert, kick, or a ban the game adds to
//! `banned-players.json`: [`HostEvent::Ban`]). The rules and the
//! violation levels are `horizon_anticheat`'s. A dedicated server has it on by default; the hub holds
//! none of this when `server.toml` turns it off (or for a LAN world), and then does exactly what vanilla's
//! server does.
use super::guest::Guest;
use super::hub::{HostEvent, Hub, TickCtx};
use super::prediction::{self, LagCredit};
use crate::collisions::SceneCollisions;
use horizon_anticheat::{Check, Config, Strikes};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_core::nbt::{JavaString, Tag};
use std::{
    collections::HashMap,
    io::{self, Write},
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

/// Window over which repeated anticheat kicks escalate a player's reconnect cooldown.
const KICK_COOLDOWN_WINDOW: Duration = Duration::from_secs(30 * 60);
/// A server tick this long is a stall: the timer judges nothing through it, and for
/// [`AFTER_STALL`] hub ticks after it (2 s at 20 a second), while the backlog it left is heard.
const STALL: Duration = Duration::from_millis(250);
const AFTER_STALL: u64 = 40;
/// Rolling MSPT above this threshold (ms) suppresses anticheat kicks and bans so server or
/// region lag does not punish honest players.
const LAG_MSPT_THRESHOLD_MS: f64 = 40.0;
/// Number of recent tick durations averaged for rolling MSPT (1 s at 20 TPS).
const MSPT_WINDOW: usize = 20;

#[derive(Clone, Copy)]
struct KickCooldown {
    kicks: u32,
    last_kick: Instant,
    blocked_until: Instant,
    last_check: Option<Check>,
}

pub struct Anticheat {
    pub config: Config,
    /// The thread writing `log`, started at the first flag: the tick only hands it the lines. Shared with
    /// the anticheats of the server's resident regions ([`Anticheat::for_region`]), as `strikes` is.
    log: Arc<Mutex<Option<LogWriter>>>,
    /// The players' kicks by check, read from `strikes` at the first kick.
    strikes: Arc<Mutex<Option<StrikeStore>>>,
    /// Recent kicks per player UUID: kick count in the window, last kick time, cooldown expiry,
    /// and the check that triggered the last kick. Shared with the regions' anticheats, as
    /// `strikes` is: a kick in a region counts at their next login.
    kick_cooldowns: Arc<Mutex<HashMap<u128, KickCooldown>>>,
    /// The backlog credit of players who left, with the hub tick they left on, for
    /// [`prediction::LAG_FLOOR_EVERY`]: a reconnect doesn't hand a client a new one. Shared with
    /// the regions' anticheats: a player may leave from a region and be admitted by the server hub.
    lag_credits: Arc<Mutex<HashMap<u128, (LagCredit, u64)>>>,
    /// When the previous server tick started, for the timer's balance.
    pub(super) last_tick: Option<Instant>,
    /// Number of ticks this hub's anticheat has observed via [`Hub::anticheat_tick`].
    /// Tracked per-hub so post-stall grace expires on resident regions too, where `Hub::ticks`
    /// does not advance via `Hub::poll`.
    ticks: u64,
    /// The anticheat tick up to which the timer flags nothing and kicks/bans are suppressed:
    /// a server or region tick over [`STALL`] has just handed the client's ticks of the stall
    /// in a heap.
    stalled_until: u64,
    /// Rolling window of recent tick execution durations (ms) for lag-based kick/ban suppression.
    tick_ms_samples: [f64; MSPT_WINDOW],
    tick_ms_len: usize,
    tick_ms_cursor: usize,
    tick_rate: f32,
    /// `[anticheat.recorder]`, when it is on.
    pub recorder: Option<Box<super::recorder::Recorder>>,
}

impl Anticheat {
    pub fn new(config: Config) -> Self {
        let recorder = config.recorder.enabled.then(|| {
            let mut settings = config.clone();
            (settings.log, settings.strikes, settings.recorder.dir) =
                (String::new(), String::new(), String::new());
            let settings = format!("{settings:#?}");
            Box::new(super::recorder::Recorder::new(
                config.recorder.clone(),
                settings,
            ))
        });
        Self {
            recorder,
            config,
            log: Arc::default(),
            strikes: Arc::default(),
            kick_cooldowns: Arc::default(),
            lag_credits: Arc::default(),
            last_tick: None,
            ticks: 0,
            stalled_until: 0,
            tick_ms_samples: [0.0; MSPT_WINDOW],
            tick_ms_len: 0,
            tick_ms_cursor: 0,
            tick_rate: 20.0,
        }
    }

    /// The anticheat of a resident region's hub (`game/runtime/regions.rs`), whose players' packets it
    /// handles on the region's thread: the same settings, flag log and kicks.
    pub fn for_region(&self) -> Self {
        Self {
            config: self.config.clone(),
            log: Arc::clone(&self.log),
            strikes: Arc::clone(&self.strikes),
            tick_rate: self.tick_rate,
            kick_cooldowns: Arc::clone(&self.kick_cooldowns),
            lag_credits: Arc::clone(&self.lag_credits),
            // Stall and MSPT state are this hub's own ticking: a region's ticks are its own.
            last_tick: None,
            ticks: 0,
            stalled_until: 0,
            tick_ms_samples: [0.0; MSPT_WINDOW],
            tick_ms_len: 0,
            tick_ms_cursor: 0,
            // One recorder per server, in the server hub's anticheat (main's AC-4): a region's
            // flags are not windowed, and its turns fall back to each guest's own record
            // (`lan::recorder::play_turn`), so prediction checks still run there.
            recorder: None,
        }
    }

    /// Records the execution duration of a completed server or region tick.
    pub(super) fn record_tick_duration(&mut self, duration: Duration) {
        let ms = duration.as_secs_f64() * 1000.0;
        self.tick_ms_samples[self.tick_ms_cursor] = ms;
        self.tick_ms_cursor = (self.tick_ms_cursor + 1) % MSPT_WINDOW;
        if self.tick_ms_len < MSPT_WINDOW {
            self.tick_ms_len += 1;
        }
        if duration > STALL {
            self.stalled_until = self
                .stalled_until
                .max(self.ticks.saturating_add(AFTER_STALL));
        }
    }

    /// Rolling average tick execution time in milliseconds over the last [`MSPT_WINDOW`] ticks,
    /// or `0.0` before any tick duration has been recorded.
    pub(super) fn mspt_ms(&self) -> f64 {
        if self.tick_ms_len == 0 {
            return 0.0;
        }
        let sum: f64 = self.tick_ms_samples[..self.tick_ms_len].iter().sum();
        sum / self.tick_ms_len as f64
    }

    /// Whether this hub is currently stalled (`> 250 ms`) or inside the post-stall grace window.
    pub(super) fn is_stalled(&self) -> bool {
        self.ticks < self.stalled_until || self.last_tick.is_some_and(|t| t.elapsed() > STALL)
    }

    /// Whether this hub is lagging enough to suppress anticheat kicks and bans
    /// (`MSPT > 40.0 ms`, an active `> 250 ms` stall, or the post-stall grace window).
    pub(super) fn is_lagging(&self) -> bool {
        self.is_stalled() || self.mspt_ms() > LAG_MSPT_THRESHOLD_MS
    }

    /// A guest admitted at hub tick `now`: one that left within [`prediction::LAG_FLOOR_EVERY`]
    /// comes back with the backlog credit it left with, topped up, on a record made now, before any
    /// packet of its can make one.
    pub(super) fn admitted(&mut self, g: &mut Guest, now: u64) {
        if let Some(lag) = self.returning_lag_credit(g.uuid, now) {
            g.record.get_or_insert_default().set_lag(lag);
        }
    }

    /// Keeps the backlog credit of guest `g`, leaving at hub tick `now`, for its reconnect. A
    /// credit no replay spent and no top-up marks needs nothing kept.
    pub(super) fn keep_lag_credit(&mut self, g: &Guest, now: u64) {
        let mut credits = self
            .lag_credits
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        credits.retain(|_, &mut (_, left)| now.saturating_sub(left) < prediction::LAG_FLOOR_EVERY);
        let lag = LagCredit::of(g.replay.as_deref(), g.record.as_deref());
        if lag != LagCredit::default() {
            credits.insert(g.uuid, (lag, now));
        }
    }

    /// The backlog credit player `uuid` comes back with at hub tick `now`, topped up: the one it
    /// left with, if it left within [`prediction::LAG_FLOOR_EVERY`].
    fn returning_lag_credit(&mut self, uuid: u128, now: u64) -> Option<LagCredit> {
        let mut credits = self
            .lag_credits
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (mut lag, left) = credits.remove(&uuid)?;
        (now.saturating_sub(left) < prediction::LAG_FLOOR_EVERY).then(|| {
            lag.top_up(now);
            lag
        })
    }
    /// Records an anticheat kick for `uuid` and returns the reconnect cooldown to enforce
    /// (0 on the 1st kick in 30m, then 1m, 5m, 15m on repeat kicks).
    fn record_kick_cooldown(&mut self, uuid: u128, check: Option<Check>, now: Instant) -> Duration {
        let mut cooldowns = self
            .kick_cooldowns
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let prev = cooldowns
            .get(&uuid)
            .copied()
            .filter(|entry| now.saturating_duration_since(entry.last_kick) <= KICK_COOLDOWN_WINDOW)
            .map_or(0, |entry| entry.kicks);
        let kicks = prev.saturating_add(1);
        let wait = match kicks {
            0 | 1 => Duration::ZERO,
            2 => Duration::from_secs(60),
            3 => Duration::from_secs(300),
            _ => Duration::from_secs(900),
        };
        cooldowns.insert(
            uuid,
            KickCooldown {
                kicks,
                last_kick: now,
                blocked_until: now + wait,
                last_check: check,
            },
        );
        wait
    }

    /// Remaining reconnect cooldown and last kicked check for `uuid`, if any.
    fn reconnect_wait(&mut self, uuid: u128, now: Instant) -> Option<(Duration, Option<Check>)> {
        let mut cooldowns = self
            .kick_cooldowns
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let entry = *cooldowns.get(&uuid)?;
        if entry.blocked_until > now {
            return Some((
                entry.blocked_until.saturating_duration_since(now),
                entry.last_check,
            ));
        }
        if now.saturating_duration_since(entry.last_kick) > KICK_COOLDOWN_WINDOW {
            cooldowns.remove(&uuid);
        }
        None
    }

    fn write_log(&mut self, line: &str) {
        if self.config.log.is_empty() {
            return;
        }
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        if log.is_none() {
            let path = std::path::PathBuf::from(&self.config.log);
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let Ok(file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            else {
                return;
            };
            // A flood of flags (a lagging player, the load-test bots) wrote to the disk on the
            // tick thread, one line at a time: the lines go to a writer thread instead, in order.
            let (send, lines) = std::sync::mpsc::channel::<String>();
            let Ok(thread) = std::thread::Builder::new()
                .name("anticheat-log".into())
                .spawn(move || {
                    write_log_loop(path, file, lines, ANTICHEAT_LOG_MAX_BYTES);
                })
            else {
                return;
            };
            *log = Some(LogWriter {
                send: Some(send),
                thread: Some(thread),
            });
        }
        if let Some(send) = log.as_ref().and_then(|log| log.send.as_ref()) {
            let time = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
            let _ = send.send(format!("[{time}] {line}\n"));
        }
    }

    /// Player `uuid` was kicked by `check`: its kicks by it so far and whether this one bans. The
    /// count is saved at once, so a restart doesn't forgive it.
    fn strike(&mut self, uuid: u128, check: Check) -> (u32, bool) {
        let path = Path::new(&self.config.strikes);
        let mut store = self.strikes.lock().unwrap_or_else(PoisonError::into_inner);
        let store = store.get_or_insert_with(|| read_strikes(path));
        let ban_after = self.config.actions(check).ban_after;
        let kick = store.strikes.kick(&uuid_text(uuid), check, ban_after);
        if store.persist {
            let result = serde_json::to_vec_pretty(&store.strikes).and_then(|json| {
                horizon_server_files::durable::write(path, &json).map_err(serde_json::Error::io)
            });
            if let Err(error) = result {
                log::warn!(
                    "Could not save anticheat strikes to {}: {error}",
                    path.display()
                );
            }
        }
        kick
    }
}

struct StrikeStore {
    strikes: Strikes,
    /// False when persistence is disabled or the existing file could not be read cleanly, so
    /// subsequent kicks keep counting in memory without overwriting the file on disk.
    persist: bool,
}

fn read_strikes(path: &Path) -> StrikeStore {
    if path.as_os_str().is_empty() {
        return StrikeStore {
            strikes: Strikes::default(),
            persist: false,
        };
    }
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(strikes) => StrikeStore {
                strikes,
                persist: true,
            },
            Err(error) => {
                log::warn!("Invalid anticheat strikes in {}: {error}", path.display());
                StrikeStore {
                    strikes: Strikes::default(),
                    persist: false,
                }
            }
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => StrikeStore {
            strikes: Strikes::default(),
            persist: true,
        },
        Err(error) => {
            log::warn!(
                "Could not read anticheat strikes from {}: {error}",
                path.display()
            );
            StrikeStore {
                strikes: Strikes::default(),
                persist: false,
            }
        }
    }
}

/// The flag log's writer thread. Dropped with the anticheat (the server stopping), it closes the
/// channel and waits for the thread to write every line handed to it, so none is lost.
struct LogWriter {
    send: Option<std::sync::mpsc::Sender<String>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for LogWriter {
    fn drop(&mut self) {
        self.send = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A UUID as `banned-players.json` writes it.
fn uuid_text(uuid: u128) -> String {
    let h = format!("{uuid:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    )
}

/// Server ticks a claim of the ground keeps its height after the ground last held the player.
const GROUND_GRACE: u64 = 10;

/// How `ground` refused a claim of the ground ([`Hub::anticheat_ground`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GroundRefusal {
    /// Flagged and dropped.
    Dropped,
    /// Dropped without a flag: the same claim again, standing still where one was dropped, or one
    /// made before the client could hear the blocks under it (`Hub::ghost_grace`). The move counts
    /// toward vanilla's floating kick and the client is told the blocks under it.
    Again,
    /// Flagged, and the player kicked: the move is refused.
    Kicked,
}

/// Whether an entity of `kind` at `at` may carry a player standing at `player`: the entities players
/// stand on (boats, rafts, minecarts, shulkers, happy ghasts, 4 blocks tall), within 4 blocks sideways and
/// from a block above the player to a little more than a happy ghast's height below.
fn carries_player(kind: &str, at: [f64; 3], player: [f64; 3]) -> bool {
    let carrier = kind.ends_with("boat")
        || kind.ends_with("raft")
        || kind.contains("minecart")
        || kind == "minecraft:shulker"
        || kind == "minecraft:happy_ghast";
    let up = player[1] - at[1];
    carrier
        && (at[0] - player[0]).abs() < 4.0
        && (at[2] - player[2]).abs() < 4.0
        && (-1.0..=4.5).contains(&up)
}

/// Whether a moving piston (piston/slime elevator or flying machine) is within reach of `player`,
/// matching `game::network::prediction`'s `moving_pistons` excuse so `ground` doesn't judge a
/// player standing on a block mid-transition.
fn near_moving_piston<T>(pistons: &[([i32; 3], T)], player: [f64; 3]) -> bool {
    pistons.iter().any(|(p, _)| {
        (f64::from(p[0]) + 0.5 - player[0]).abs() <= 2.5
            && (f64::from(p[2]) + 0.5 - player[2]).abs() <= 2.5
            && (player[1] - (f64::from(p[1]) + 0.5)).abs() <= 2.5
    })
}

fn text(s: &str, color: &str) -> Tag {
    Tag::compound([
        ("text", Tag::String(JavaString::from(s))),
        ("color", Tag::String(JavaString::from(color))),
    ])
}

impl Hub {
    /// Turn the anticheat on with these settings, or off (`config.enabled` false).
    pub fn set_anticheat(&mut self, config: Config) {
        self.anticheat = config.enabled.then(|| Box::new(Anticheat::new(config)));
    }

    /// The start of a server tick (or of a resident region's, `game/runtime/regions.rs`): the time since each
    /// player's balance was last given it fills the balance. The clock is the player's, so one that moves between
    /// the server's hub and a region's is given every moment once.
    pub fn anticheat_tick(&mut self, tick_rate: f32) {
        let Some(ac) = self.anticheat.as_deref_mut() else {
            return;
        };
        ac.ticks = ac.ticks.saturating_add(1);
        let now = Instant::now();
        let elapsed = ac.last_tick.replace(now).map(|t| now - t);
        if elapsed.is_some_and(|e| e > STALL) {
            ac.stalled_until = ac.stalled_until.max(ac.ticks.saturating_add(AFTER_STALL));
        }
        if !ac.config.runs(Check::Timer) {
            return;
        }
        let now = Instant::now();
        // A new tick rate reaches the client a little later: both start again.
        let restart = ac.tick_rate != tick_rate;
        ac.tick_rate = tick_rate;
        self.guests.update_all(|g| {
            let ms = g
                .anticheat
                .timer_at
                .replace(now)
                .map_or(0.0, |t| (now - t).as_secs_f64() * 1000.0);
            if restart {
                g.anticheat.timer.reset();
            }
            g.anticheat.timer.elapse(ms, &ac.config.timer);
        });
    }

    /// Records how long this hub's server or region tick took to execute, for lag-based
    /// anticheat kick/ban suppression.
    pub fn anticheat_record_tick_duration(&mut self, duration: Duration) {
        if let Some(ac) = self.anticheat.as_deref_mut() {
            ac.record_tick_duration(duration);
        }
    }

    /// ServerboundClientTickEndPacket: one client tick spent.
    pub(super) fn anticheat_tick_end(&mut self, i: usize, events: &mut Vec<HostEvent>) {
        let Some(ac) = self.anticheat.as_deref() else {
            return;
        };
        if ac.config.runs(Check::Combat)
            && let Some(foul) = self.guests.update(i, |g| g.anticheat.attacks.tick_end())
        {
            self.combat_foul(i, foul, events);
        }
        let Some(ac) = self.anticheat.as_deref() else {
            return;
        };
        let runs_pred = ac.config.runs(Check::Prediction);
        if runs_pred || ac.config.runs(Check::Blatant) {
            let overdue = self.guests.update(i, |g| {
                let (input, sprinting) = (g.input, g.client_sprinting);
                let record = g.record.get_or_insert_default();
                record.tick_end(input, sprinting);
                record
                    .overdue()
                    .filter(|_| record.ended().is_multiple_of(20))
            });
            // A client that leaves the pings unanswered keeps the replay from knowing what it had
            // seen: once a second while it does, that counts as a tick as far off as one can weigh.
            if runs_pred && let Some(pings) = overdue {
                let detail = format!("left the server's last {pings} pings unanswered");
                self.flag(i, Check::Prediction, 5.0, &detail, events);
            }
        }
        let Some(ac) = self.anticheat.as_deref() else {
            return;
        };
        if !ac.config.runs(Check::Timer) {
            return;
        }
        let (rate, config) = (ac.tick_rate, &ac.config.timer);
        // A tick end heard while the server is stuck in a tick (the client's ticks of a stall
        // handled before the next tick credits its time), or just after one, is no fast client.
        let stalled = ac.is_stalled();
        if let Some(ahead) = self
            .guests
            .update(i, |g| g.anticheat.timer.tick_end(rate, config))
            .filter(|_| !stalled)
        {
            // Count only the first timer flag per 10-second wall-clock window with weight 2,
            // so lag-spike bursts do not stack onto clean connections.
            if self
                .guests
                .update(i, |g| g.anticheat.timer.take_flag_window())
            {
                self.flag(
                    i,
                    Check::Timer,
                    2.0,
                    &format!("{ahead:.0} ms ahead"),
                    events,
                );
            }
        }
    }

    /// ServerboundAttackPacket on entity `target`: `combat`. Returns whether the attack is dropped:
    /// from `setback` on, every attack is, until the level decays below it.
    pub(super) fn anticheat_attack(
        &mut self,
        i: usize,
        target: i32,
        events: &mut Vec<HostEvent>,
    ) -> bool {
        let Some(ac) = self.anticheat.as_deref() else {
            return false;
        };
        if !ac.config.runs(Check::Combat) {
            return false;
        }
        if let Some(foul) = self
            .guests
            .update(i, |g| g.anticheat.attacks.attack(target))
            && self.combat_foul(i, foul, events)
        {
            return true;
        }
        let Some(ac) = self.anticheat.as_deref() else {
            return false;
        };
        let setback = ac.config.combat.setback;
        setback > 0.0
            && self
                .guests
                .update(i, |g| g.anticheat.vl(&ac.config, Check::Combat, self.ticks))
                >= setback
    }

    /// ServerboundPunchPacket: the arm swung, for `combat`.
    pub(super) fn anticheat_swing(&mut self, i: usize) {
        if self.anticheat.is_some() {
            self.guests.update(i, |g| g.anticheat.attacks.swing());
        }
    }

    fn combat_foul(
        &mut self,
        i: usize,
        foul: horizon_anticheat::combat::Foul,
        events: &mut Vec<HostEvent>,
    ) -> bool {
        use horizon_anticheat::combat::Foul;
        let detail = match foul {
            Foul::NoSwing(n) => {
                format!("attacked without swinging ({n} more attacks than swings in a tick)")
            }
            Foul::TwoTargets(first, then) => {
                format!("attacked entities {first} and {then} in one tick")
            }
        };
        self.flag(i, Check::Combat, 1.0, &detail, events)
    }

    /// `ground`, for a move from guest `i` that says it ends on the ground at `to` (`stands`: the move
    /// itself was stopped by something below): None when the claim stands (or isn't judged, or the check
    /// only logs: `setback = 0`), else how it was refused. A false claim is dropped (vanilla's fall
    /// damage follows); the player is never sent back, and the move doesn't count toward vanilla's
    /// floating kick. A claim at the height where the ground last held the player, within half a
    /// second, isn't judged: the block may have gone server-side (broken, pushed) before the client
    /// heard.
    pub(super) fn anticheat_ground(
        &mut self,
        i: usize,
        to: [f64; 3],
        stands: bool,
        ctx: &TickCtx,
        events: &mut Vec<HostEvent>,
    ) -> Option<GroundRefusal> {
        if !self.anticheat.as_deref()?.config.runs(Check::Ground) {
            return None;
        }
        // Standing still where the server has the player at rest: no fall to skip, whatever holds the
        // player up (a block the server doesn't have, seen on the official server after a long
        // teleport). Hovering is vanilla's floating kick. A claim without a new position while the
        // server has the player falling would end that fall: it is judged like any other.
        let still = self.guests[i].position == to;
        if still && !self.falling(i) {
            return None;
        }
        let ticks = self.ticks;
        // Entity.move resolves Y first, where the body starts, then X and Z: on the tick a player
        // walks off an edge (or lands on one and slides off it), the client stands on what is under
        // the move's start. A vanilla client did that once a step down every slope and staircase.
        let from = self.guests[i].position;
        let held_at_start = || self.ground_holds(i, [from[0], to[1], from[2]], ctx) != Some(false);
        if stands || self.ground_holds(i, to, ctx)? || held_at_start() {
            self.guests
                .update(i, |g| g.anticheat.ground = Some((ticks, to[1])));
            return None;
        }
        if self.guests[i].anticheat.ground.is_some_and(|(t, y)| {
            ticks.saturating_sub(t) <= GROUND_GRACE && (y - to[1]).abs() < 1.0E-3
        }) {
            return None;
        }
        // The same claim again, standing still where one was dropped: dropped again, without a flag.
        // A client on a block the server doesn't have sends one with every turn of its head.
        // A client on a block the server doesn't have (a ghost block) was just told what is under
        // it: until that arrives, every move claims the ground again.
        if (still && self.guests[i].anticheat.ground_refused == Some(to)) || self.ghost_grace(i, to)
        {
            let logs_only = self.anticheat.as_deref()?.config.ground.setback == 0.0;
            return (!logs_only).then_some(GroundRefusal::Again);
        }
        let (fx, fz) = (to[0].floor() as i32, to[2].floor() as i32);
        let below = if self
            .encoder
            .has_fluid(ctx.world.block(fx, to[1].floor() as i32 - 1, fz).0)
        {
            "on a fluid"
        } else {
            "in the air"
        };
        let detail = format!(
            "claims the ground {below} at {:.1} {:.1} {:.1}",
            to[0], to[1], to[2]
        );
        self.flag(i, Check::Ground, 1.0, &detail, events);
        if self.anticheat.as_deref()?.config.ground.setback == 0.0 {
            return None;
        }
        // The correction is the dropped claim, never a setback: sent back into the air it claimed to
        // stand in, an honest player (on a block the server doesn't have) claims it again and again,
        // and hovers there until vanilla's floating kick. Only the anticheat's own kick ends it.
        self.guests
            .update(i, |g| g.anticheat.ground_refused = Some(to));
        Some(if self.guests[i].left_reason.is_empty() {
            GroundRefusal::Dropped
        } else {
            GroundRefusal::Kicked
        })
    }

    /// Whether the server has guest `i` falling: its last accepted move did not end on the ground,
    /// and its body has a fall distance or a move accepted this tick went down.
    fn falling(&self, i: usize) -> bool {
        let g = &self.guests[i];
        !g.on_ground
            && (g.motion.as_ref().is_some_and(|m| m.fall_distance > 0.0)
                || g.moves.iter().any(|m| m.to[1] < m.from[1]))
    }

    /// Whether something at `to` can hold guest `i` up; None: not judged. Only blocks that can't hold
    /// anyone are judged: nothing but air and fluids around the feet, and no collision a tenth of a block
    /// below. Anything else (powder snow, scaffolding, a block the server doesn't have yet) and a boat,
    /// minecart, shulker or happy ghast under the player: not judged. A block beside the feet that
    /// goes on up past them (a wall, a shaft's side) is no ground: a fall along one is judged.
    fn ground_holds(&self, i: usize, to: [f64; 3], ctx: &TickCtx) -> Option<bool> {
        let g = &self.guests[i];
        // No fall damage to skip.
        if g.creative() || g.spectator() || g.fall_flying {
            return None;
        }
        let binding = ctx.collision?;
        if !ctx.world.loaded(to[0].floor() as i32, to[2].floor() as i32) {
            return None;
        }
        let half = f64::from(g.dimensions().width) / 2.0;
        let lo =
            [to[0] - half - 0.0625, to[1] - 0.6, to[2] - half - 0.0625].map(|v| v.floor() as i32);
        let hi = [to[0] + half + 0.0625, to[1], to[2] + half + 0.0625].map(|v| v.floor() as i32);
        let empty = |x: i32, y: i32, z: i32| {
            let state = ctx.world.block(x, y, z).0;
            self.encoder.is_air(state) || self.encoder.has_fluid(state)
        };
        // Whether the body is over the cell along an axis, by more than a move may enter a block
        // (`Hub::collide` refuses 1.0E-5).
        let over = |at: f64, cell: i32| {
            at - half + 1.0e-4 < f64::from(cell + 1) && at + half - 1.0e-4 > f64::from(cell)
        };
        for x in lo[0]..=hi[0] {
            for z in lo[2]..=hi[2] {
                let beside = !(over(to[0], x) && over(to[2], z));
                for y in lo[1]..=hi[1] {
                    // A block under the body may hold it whatever its shape, and one beside it by
                    // its top (an edge the body is a hair off). With a block on top of it, it is a
                    // wall: every fall down a shaft or a cliff's face went unjudged for it, and a
                    // no-fall's claims there stood.
                    if !empty(x, y, z) && !(beside && !empty(x, y + 1, z)) {
                        return None;
                    }
                }
            }
        }
        if ctx
            .entities
            .iter()
            .any(|e| carries_player(&e.kind, e.position, to))
            || near_moving_piston(&ctx.world.moving_pistons, to)
        {
            return None;
        }
        // A waterlogged slab or stairs: their shape holds the player.
        let height = f64::from(g.dimensions().height);
        let feet = Aabb::new(
            Vec3::new(to[0] - half, to[1], to[2] - half),
            Vec3::new(to[0] + half, to[1] + height, to[2] + half),
        );
        let mut scene = SceneCollisions {
            world: ctx.world,
            binding,
            subject: None,
        };
        let down = Vec3::new(0.0, -0.1, 0.0);
        // A support probe — is the feet's 0.1 down blocked? — not an
        // `Entity.move` (arismoko/horizon#2414): the gate is for moves, this asks the blocks.
        #[allow(clippy::disallowed_methods)]
        let held = scene
            .resolve(feet, down, 0.0, false)
            .is_ok_and(|done| done.y > down.y);
        Some(held)
    }

    /// `check` failed for guest `i`: raise its level, log it, and act on it. Returns whether the move or
    /// action is cancelled (the player is sent back, or kicked).
    pub(super) fn flag(
        &mut self,
        i: usize,
        check: Check,
        weight: f32,
        detail: &str,
        events: &mut Vec<HostEvent>,
    ) -> bool {
        self.flag_to(i, check, weight, detail, events, None)
    }

    /// `prediction`: guest `conn`'s ticks that landed off the replay. A setback sends the player
    /// back to `agreed`, where its moves last agreed.
    pub fn anticheat_prediction(
        &mut self,
        conn: u32,
        over: &super::prediction::Over,
        agreed: [f64; 3],
        blatant_boundary: Option<super::prediction::MoveBoundary>,
        dimension: &str,
        using: &str,
    ) -> Vec<HostEvent> {
        let mut events = Vec::new();
        // The item the server has the player using when the ticks were played (`none`, or its name
        // and the ticks so far): its slowdown is in the replay, so a line with the replay a fifth
        // as fast as the client tells which item the server thought was in use.
        let dimension = &format!("{dimension}, using {using}");
        if let Some(i) = self.guests.iter().position(|g| g.conn == conn) {
            let runs_blatant = self
                .anticheat
                .as_deref()
                .is_some_and(|ac| ac.config.runs(Check::Blatant));
            let runs_prediction = self
                .anticheat
                .as_deref()
                .is_some_and(|ac| ac.config.runs(Check::Prediction));
            // Evaluate Blatant first so its anchored `gross_from` setback takes precedence if both act.
            if over.gross > 0 && runs_blatant {
                let gticks = if over.gross == 1 { "tick" } else { "ticks" };
                let gworst = over.gross_worst.map_or(String::new(), |p| {
                    format!("; {}, dim {dimension}", p.describe())
                });
                let kind = if over.gross_air {
                    "air flight exceeded replay"
                } else {
                    "ground speed exceeded replay"
                };
                let gdetail = format!("{kind} ({} {gticks}{gworst})", over.gross);
                self.flag_to(
                    i,
                    Check::Blatant,
                    over.gross as f32,
                    &gdetail,
                    &mut events,
                    Some((over.gross_from.unwrap_or(agreed), blatant_boundary)),
                );
                self.blatant_shadow(i, over.gross, over.gross_weight);
            }
            if over.ticks > 0 && runs_prediction {
                let ticks = if over.ticks == 1 { "tick" } else { "ticks" };
                // The worst tick as played, so the log tells a lag, a glide or a ladder from a cheat.
                let worst = over.at_worst.map_or(String::new(), |p| {
                    format!("; {}, dim {dimension}", p.describe())
                });
                let detail = format!(
                    "moved up to {:.3} blocks off what its keys allow ({} {ticks}{worst})",
                    over.worst, over.ticks
                );
                let weight = over.weight;
                self.flag_to(
                    i,
                    Check::Prediction,
                    weight,
                    &detail,
                    &mut events,
                    Some((agreed, None)),
                );
            }
        }
        events
    }

    /// Blatant's shadow score ([`horizon_anticheat::shadow`]): guest `i`'s `ticks` gross ticks,
    /// weighing `weight`. A would-be kick is a line in the log and nothing else.
    pub(super) fn blatant_shadow(&mut self, i: usize, ticks: u32, weight: f32) {
        let now = self.ticks;
        let Some(ac) = self.anticheat.as_deref_mut() else {
            return;
        };
        if !self.guests[i].left_reason.is_empty() {
            return;
        }
        let config = &ac.config.blatant;
        let Some((would, name)) = self.guests.update(i, |g| {
            let would = g.anticheat.shadow.add(config, ticks, weight, now);
            would.map(|would| (would, g.name.clone()))
        }) else {
            return;
        };
        let (kick, window) = (config.shadow_kick, config.shadow_window_s);
        let why = match (would.by_level, would.by_count) {
            (true, true) => format!(
                "level {:.1} of {kick}, and {} gross ticks in {window} s",
                would.level, would.recent
            ),
            (true, false) => format!("level {:.1} of {kick}", would.level),
            _ => format!("{} gross ticks in {window} s", would.recent),
        };
        ac.write_log(&format!(
            "{name} would be kicked by blatant's shadow score ({why}); log only"
        ));
    }

    /// [`Hub::flag`], whose setback sends the player to `back` (where it was by default).
    fn flag_to(
        &mut self,
        i: usize,
        check: Check,
        weight: f32,
        detail: &str,
        events: &mut Vec<HostEvent>,
        back: Option<([f64; 3], Option<super::prediction::MoveBoundary>)>,
    ) -> bool {
        let ticks = self.ticks;
        let Some(ac) = self.anticheat.as_deref_mut() else {
            return false;
        };
        // Kicked or banned already, and leaving: what it still had queued (a lagging client's ticks)
        // is dropped, and counts no second strike in the session the first kick warned.
        if !self.guests[i].left_reason.is_empty() {
            return true;
        }
        let (v, uuid, name) = self.guests.update(i, |g| {
            (
                g.anticheat.flag(&ac.config, check, weight, ticks),
                g.uuid,
                g.name.clone(),
            )
        });
        let lag_suppressed = v.kick && ac.is_lagging();
        let kick = v.kick && !lag_suppressed;
        if let Some(recorder) = ac.recorder.as_deref_mut() {
            let conn = self.guests[i].conn;
            recorder.flag(conn, check.name(), weight, v.vl, v.setback, kick, ticks);
        }
        let ban_after = ac.config.actions(check).ban_after;
        let (kicks, ban, cooldown) = if kick {
            let (k, b) = ac.strike(uuid, check);
            let wait = if b {
                Duration::ZERO
            } else {
                ac.record_kick_cooldown(uuid, Some(check), Instant::now())
            };
            (k, b, wait)
        } else {
            (0, false, Duration::ZERO)
        };
        let warned;
        let action = if ban {
            ", banned"
        } else if kick && ban_after > 0 {
            warned = format!(", kicked ({kicks} of {ban_after} before a ban)");
            &warned
        } else if kick {
            ", kicked"
        } else if lag_suppressed {
            if v.setback && check == Check::Combat {
                ", attacks dropped, kick suppressed (server lag)"
            } else if v.setback && check == Check::Ground {
                ", claim dropped, kick suppressed (server lag)"
            } else if v.setback {
                ", sent back, kick suppressed (server lag)"
            } else {
                ", kick suppressed (server lag)"
            }
        } else if v.setback && check == Check::Combat {
            ", attacks dropped"
        } else if v.setback && check == Check::Ground {
            ", claim dropped"
        } else if v.setback {
            ", sent back"
        } else {
            ""
        };
        let line = format!(
            "{name} failed {} (VL {:.1}): {detail}{action}",
            check.name(),
            v.vl
        );
        ac.write_log(&line);
        let send_alerts = ac.config.alerts;
        let alert_level = ac.config.alert_level;
        // A kick or a ban is always told, so an operator can undo one that was wrong.
        if v.alert || v.kick {
            events.push(HostEvent::Warn(format!("[Anticheat] {line}")));
            if send_alerts {
                let content = Tag::compound([
                    ("text", Tag::String(JavaString::from("[Anticheat] "))),
                    ("color", Tag::String(JavaString::from("red"))),
                    ("extra", Tag::List(vec![text(&line, "gray")])),
                ]);
                self.system_message_to_guests(
                    content,
                    |o| o.permission >= alert_level,
                    |e| e.permission >= alert_level && e.chat_visibility != 2,
                );
            }
        }
        if ban {
            // The game bans as `/ban` does, and its kick says so.
            events.push(HostEvent::Ban {
                uuid,
                name,
                reason: format!("Horizon anticheat: {}", check.name()),
            });
        } else if kick {
            self.anticheat_kick_with_wait(self.guests[i].conn, Some(check), cooldown);
        } else if v.setback
            && !matches!(check, Check::Combat | Check::Ground)
            && self.guests[i].awaiting_teleport.is_none()
        {
            if check == Check::Blatant
                && let Some((back, boundary)) = back
            {
                // Only a boundary proved in the current movement scope can keep queued moves.
                self.guests.update(i, |g| {
                    let stationary = g.moves.is_empty()
                        && g.position == back
                        && boundary.is_some_and(|id| g.movement_boundary == Some((id, back)));
                    let boundary =
                        boundary.filter(|_| g.moves_origin.teleport == g.teleport_counter);
                    let at_start = boundary.is_some_and(|id| g.moves_origin.boundary == Some(id))
                        && g.moves.first().is_some_and(|m| m.from == back);
                    // Replay agrees at the end of a client tick. Several reports can belong to
                    // that tick, so take its last committed report, including any ground update.
                    let keep = boundary
                        .and_then(|id| g.moves.iter().rposition(|m| m.boundary == Some(id)))
                        .filter(|&i| g.moves[i].to == back)
                        .map_or(0, |i| i + 1);
                    g.moves.truncate(keep);
                    if let Some(last) = g.moves.last() {
                        g.on_ground = last.on_ground;
                        g.rests_on_ground = last.rests_on_ground;
                        g.known_movement = last.delta();
                    } else {
                        g.on_ground = at_start && g.moves_from_ground || stationary && g.on_ground;
                        g.rests_on_ground = at_start && g.moves_origin.rests_on_ground
                            || stationary && g.rests_on_ground;
                        g.known_movement = [0.0; 3];
                    }
                    g.movement_this_tick = false;
                    g.client_is_floating = false;
                });
            }
            self.resend_teleport(i, back.map(|(at, _)| at));
        }
        v.setback || kick
    }

    /// Disconnects `conn` for the anticheat.
    pub fn anticheat_kick(&mut self, conn: u32, check: Option<Check>) {
        let msg = format_kick_message(check, Duration::ZERO);
        self.kick(conn, text(&msg, "white"));
    }

    fn anticheat_kick_with_wait(&mut self, conn: u32, check: Option<Check>, wait: Duration) {
        let msg = format_kick_message(check, wait);
        self.kick(conn, text(&msg, "white"));
    }

    /// Rejects a reconnecting `conn` if `uuid` is still inside its escalating anticheat kick
    /// cooldown. Returns `true` when rejected.
    pub fn anticheat_reject_cooldown(&mut self, conn: u32, uuid: u128) -> bool {
        let Some((wait, check)) = self
            .anticheat
            .as_deref_mut()
            .and_then(|ac| ac.reconnect_wait(uuid, Instant::now()))
        else {
            return false;
        };
        let msg = format_kick_message(check, wait);
        self.kick(conn, text(&msg, "white"));
        true
    }
}

fn format_kick_message(check: Option<Check>, wait: Duration) -> String {
    match (check, wait.is_zero()) {
        (Some(check), true) => format!("Kicked by the server's anticheat: {}.", check.kick_hint()),
        (Some(check), false) => format!(
            "Kicked by the server's anticheat: {}. Try again in {}.",
            check.kick_hint(),
            format_cooldown(wait)
        ),
        (None, true) => "Kicked by the server's anticheat.".to_owned(),
        (None, false) => format!(
            "Kicked by the server's anticheat. Try again in {}.",
            format_cooldown(wait)
        ),
    }
}

fn format_cooldown(wait: Duration) -> String {
    let secs = wait.as_secs().max(1);
    if secs >= 60 {
        let mins = secs / 60;
        let rem = secs % 60;
        if rem == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {rem}s")
        }
    } else {
        format!("{secs}s")
    }
}

/// Maximum size of `anticheat.log` before rotating to `anticheat.log.1` (50 MiB).
const ANTICHEAT_LOG_MAX_BYTES: u64 = 50 * 1024 * 1024;

fn rotated_log_path(path: &Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".1");
    std::path::PathBuf::from(name)
}

fn write_log_loop(
    path: std::path::PathBuf,
    file: std::fs::File,
    lines: std::sync::mpsc::Receiver<String>,
    max_bytes: u64,
) {
    let mut written = file.metadata().map_or(0, |m| m.len());
    let mut file = std::io::BufWriter::new(file);
    let rotate_if_needed = |file: &mut std::io::BufWriter<std::fs::File>, written: &mut u64| {
        if *written < max_bytes {
            return;
        }
        let _ = file.flush();
        let backup = rotated_log_path(&path);
        let _ = std::fs::rename(&path, &backup);
        if let Ok(fresh) = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
        {
            *file = std::io::BufWriter::new(fresh);
            *written = 0;
        }
    };
    while let Ok(entry) = lines.recv() {
        rotate_if_needed(&mut file, &mut written);
        let bytes = entry.as_bytes();
        if file.write_all(bytes).is_ok() {
            written = written.saturating_add(bytes.len() as u64);
        }
        for entry in lines.try_iter() {
            rotate_if_needed(&mut file, &mut written);
            let bytes = entry.as_bytes();
            if file.write_all(bytes).is_ok() {
                written = written.saturating_add(bytes.len() as u64);
            }
        }
        let _ = file.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A player kicked once on the server's thread and once more in a resident region is banned at
    /// the second kick, as when both happen on the server's thread.
    #[test]
    fn a_regions_anticheat_counts_the_servers_kicks() {
        let mut config = Config {
            strikes: String::new(),
            ..Config::default()
        };
        config.ground.ban_after = 2;
        let mut server = Anticheat::new(config);
        let mut region = server.for_region();
        assert_eq!(server.strike(7, Check::Ground), (1, false));
        assert_eq!(region.strike(7, Check::Ground), (2, true));
    }

    /// No check bans by default (`ban_after = 0`), so the strikes tests give Ground a second-kick
    /// ban to see the count reset when it bans.
    fn ground_bans_at_two(strikes: &std::path::Path) -> Config {
        let mut config = Config {
            strikes: strikes.to_str().unwrap().to_owned(),
            ..Config::default()
        };
        config.ground.ban_after = 2;
        config
    }
    mod fuzz;

    #[test]
    fn a_failed_strike_save_keeps_the_last_complete_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("strikes.json");
        let config = ground_bans_at_two(&path);

        let mut first = Anticheat::new(config.clone());
        assert_eq!(first.strike(1, Check::Ground), (1, false));
        let before = std::fs::read(&path).unwrap();
        assert!(!before.is_empty());

        // Pointing at a directory fails to read; in-memory counts still advance
        // and the existing path is left intact rather than overwritten.
        let unreadable_dir = dir.path().join("unreadable-strikes");
        std::fs::create_dir(&unreadable_dir).unwrap();
        let mut unreadable = Anticheat::new(ground_bans_at_two(&unreadable_dir));
        assert_eq!(unreadable.strike(1, Check::Ground), (1, false));
        assert_eq!(unreadable.strike(1, Check::Ground), (2, true));
        assert!(unreadable_dir.is_dir());

        // Invalid JSON also stays intact on disk while counts continue in memory.
        let corrupt = dir.path().join("corrupt.json");
        std::fs::write(&corrupt, b"{not json").unwrap();
        let mut invalid = Anticheat::new(ground_bans_at_two(&corrupt));
        assert_eq!(invalid.strike(1, Check::Ground), (1, false));
        assert_eq!(invalid.strike(1, Check::Ground), (2, true));
        assert_eq!(std::fs::read(&corrupt).unwrap(), b"{not json");

        // When publication fails (e.g. a read-only parent directory on Unix),
        // the last complete file stays intact without relying on any staging filename.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked_dir = dir.path().join("locked");
            std::fs::create_dir(&locked_dir).unwrap();
            let locked_path = locked_dir.join("strikes.json");
            std::fs::write(&locked_path, &before).unwrap();
            let locked_config = ground_bans_at_two(&locked_path);
            let mut restarted = Anticheat::new(locked_config.clone());
            std::fs::set_permissions(&locked_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            // Skip the read-only directory assertion only if the process bypasses mode bits (e.g. root).
            let can_write_locked = std::fs::File::create(locked_dir.join("probe")).is_ok();
            let _ = std::fs::remove_file(locked_dir.join("probe"));
            if !can_write_locked {
                assert_eq!(restarted.strike(1, Check::Ground), (2, true));
                assert_eq!(std::fs::read(&locked_path).unwrap(), before);
            }
            std::fs::set_permissions(&locked_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            if !can_write_locked {
                let mut recovered = Anticheat::new(locked_config);
                assert_eq!(recovered.strike(1, Check::Ground), (2, true));
                assert_eq!(
                    read_strikes(&locked_path).strikes.0[&uuid_text(1)]["ground"],
                    0
                );
            }

            // Symlinks and Unix permissions are preserved when replacing the strikes file.
            let target = dir.path().join("real-strikes.json");
            std::fs::write(&target, &before).unwrap();
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
            let link = dir.path().join("link-strikes.json");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let mut linked = Anticheat::new(ground_bans_at_two(&link));
            assert_eq!(linked.strike(1, Check::Ground), (2, true));
            assert!(
                std::fs::symlink_metadata(&link)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            assert_eq!(
                std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(read_strikes(&target).strikes.0[&uuid_text(1)]["ground"], 0);
        }

        // Normal reload from the saved file still advances and persists.
        let mut restarted = Anticheat::new(config);
        assert_eq!(restarted.strike(1, Check::Ground), (2, true));
        assert_eq!(read_strikes(&path).strikes.0[&uuid_text(1)]["ground"], 0);
    }

    /// The log's lines reach the file in the order flagged, every one of them by the time the
    /// anticheat is dropped (the server stopping), even a flood written just before.
    #[test]
    fn the_log_keeps_every_line_in_order_up_to_the_drop() {
        let dir =
            std::env::temp_dir().join(format!("horizon-anticheat-log-{}", std::process::id()));
        let path = dir.join("logs").join("anticheat.log");
        let mut anticheat = Anticheat::new(Config {
            log: path.to_string_lossy().into_owned(),
            ..Config::default()
        });
        for i in 0..20_000 {
            anticheat.write_log(&format!("flag {i}"));
        }
        drop(anticheat);
        let written = std::fs::read_to_string(&path).expect("the log was written");
        let _ = std::fs::remove_dir_all(&dir);
        let flags: Vec<&str> = written
            .lines()
            .map(|line| line.split_once("] ").expect("a timestamp").1)
            .collect();
        assert_eq!(flags.len(), 20_000);
        assert!(
            flags
                .iter()
                .enumerate()
                .all(|(i, f)| *f == format!("flag {i}"))
        );
    }

    /// Dropping the writer waits for its thread to write what it was handed, however far behind
    /// it is.
    #[test]
    fn dropping_the_writer_waits_for_its_lines() {
        let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (send, lines) = std::sync::mpsc::channel::<String>();
        let out = std::sync::Arc::clone(&written);
        let thread = std::thread::spawn(move || {
            for line in lines {
                std::thread::sleep(std::time::Duration::from_millis(20));
                out.lock().unwrap().push(line);
            }
        });
        let writer = LogWriter {
            send: Some(send),
            thread: Some(thread),
        };
        for i in 0..5 {
            writer
                .send
                .as_ref()
                .unwrap()
                .send(format!("flag {i}"))
                .unwrap();
        }
        drop(writer);
        let expected: Vec<String> = (0..5).map(|i| format!("flag {i}")).collect();
        assert_eq!(*written.lock().unwrap(), expected);
    }

    #[test]
    fn uuids_are_written_as_the_ban_list_writes_them() {
        assert_eq!(
            uuid_text(0x069a79f4_44e9_4726_a5be_fca90e38aaf5),
            "069a79f4-44e9-4726-a5be-fca90e38aaf5"
        );
    }

    #[test]
    fn a_happy_ghasts_rider_and_a_boats_are_carried() {
        // HappyGhast is 4 blocks tall: its rider stands 4.0 above it.
        assert!(carries_player(
            "minecraft:happy_ghast",
            [0.0, 70.0, 0.0],
            [1.5, 74.0, -1.0]
        ));
        assert!(carries_player(
            "minecraft:oak_boat",
            [0.0, 62.0, 0.0],
            [0.0, 62.5625, 0.0]
        ));
        assert!(!carries_player(
            "minecraft:zombie",
            [0.0, 70.0, 0.0],
            [0.0, 71.0, 0.0]
        ));
        assert!(!carries_player(
            "minecraft:happy_ghast",
            [0.0, 70.0, 0.0],
            [0.0, 80.0, 0.0]
        ));
    }

    #[test]
    fn anticheat_log_rotates_once_it_reaches_the_size_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("anticheat.log");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(
            "first-entry-over-cap
"
            .to_owned(),
        )
        .unwrap();
        tx.send(
            "second-entry-fresh
"
            .to_owned(),
        )
        .unwrap();
        drop(tx);
        write_log_loop(path.clone(), file, rx, 16);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "second-entry-fresh
"
        );
        assert_eq!(
            std::fs::read_to_string(rotated_log_path(&path)).unwrap(),
            "first-entry-over-cap
"
        );
    }

    #[test]
    fn escalating_kick_cooldown_blocks_repeat_kicks_and_resets_after_window() {
        let mut ac = Anticheat::new(Config::default());
        let t0 = Instant::now();
        // 1st kick: no cooldown so an isolated lag kick is painless.
        assert_eq!(
            ac.record_kick_cooldown(42, Some(Check::Combat), t0),
            Duration::ZERO
        );
        assert!(ac.reconnect_wait(42, t0).is_none());
        // 2nd, 3rd, 4th kicks within 30m escalate: 60s -> 300s -> 900s, keeping the latest check.
        let t1 = t0 + Duration::from_secs(10);
        assert_eq!(
            ac.record_kick_cooldown(42, Some(Check::Ground), t1),
            Duration::from_secs(60)
        );
        assert_eq!(
            ac.reconnect_wait(42, t1 + Duration::from_secs(30)),
            Some((Duration::from_secs(30), Some(Check::Ground)))
        );
        assert!(
            ac.reconnect_wait(42, t1 + Duration::from_secs(61))
                .is_none()
        );

        let t2 = t1 + Duration::from_secs(70);
        assert_eq!(
            ac.record_kick_cooldown(42, Some(Check::Timer), t2),
            Duration::from_secs(300)
        );
        assert_eq!(
            ac.reconnect_wait(42, t2 + Duration::from_secs(60)),
            Some((Duration::from_secs(240), Some(Check::Timer)))
        );
        let t3 = t2 + Duration::from_secs(310);
        assert_eq!(
            ac.record_kick_cooldown(42, Some(Check::Blatant), t3),
            Duration::from_secs(900)
        );

        // After 30m clean window, resets back to 1st kick (0s).
        let t4 = t3 + KICK_COOLDOWN_WINDOW + Duration::from_secs(1);
        assert_eq!(
            ac.record_kick_cooldown(42, Some(Check::Prediction), t4),
            Duration::ZERO
        );
    }

    #[test]
    fn kick_message_includes_check_reason_and_optional_wait() {
        assert_eq!(
            format_kick_message(Some(Check::Combat), Duration::ZERO),
            "Kicked by the server's anticheat: invalid combat actions (disable combat or auto-attack mods)."
        );
        assert_eq!(
            format_kick_message(Some(Check::Timer), Duration::from_secs(60)),
            "Kicked by the server's anticheat: client tick speed mismatch (disable timer/speed mods). Try again in 1m."
        );
        for check in [Check::Ground, Check::Prediction, Check::Blatant] {
            assert_eq!(
                format_kick_message(Some(check), Duration::from_secs(90)),
                "Kicked by the server's anticheat: invalid movement (disable movement or flight mods). Try again in 1m 30s."
            );
        }
        assert_eq!(
            format_kick_message(None, Duration::ZERO),
            "Kicked by the server's anticheat."
        );
        assert_eq!(
            format_kick_message(None, Duration::from_secs(60)),
            "Kicked by the server's anticheat. Try again in 1m."
        );
    }

    #[test]
    fn hub_kick_and_cooldown_reconnect_carry_check_reason() {
        let (mut hub, _rx) = crate::lan::hub::tests::hub_with_a_guest();
        let mut config = Config {
            log: String::new(),
            strikes: String::new(),
            ..Config::default()
        };
        config.combat.kick = 1.0;
        config.ground.kick = 1.0;
        hub.set_anticheat(config);

        let conn = hub.guests[0].conn;
        let uuid = hub.guests[0].uuid;

        // 1st kick: includes the check's reason with no cooldown wait, and preserves server log format.
        let mut events = Vec::new();
        hub.flag(
            0,
            Check::Combat,
            1.0,
            "attacked without swinging",
            &mut events,
        );
        assert_eq!(
            hub.guests[0].left_reason,
            "Kicked by the server's anticheat: invalid combat actions (disable combat or auto-attack mods)."
        );
        assert!(events.iter().any(|e| matches!(
            e,
            HostEvent::Warn(line)
                if line == "[Anticheat] Bob failed combat (VL 1.0): attacked without swinging, kicked"
        )));

        // 2nd kick within the cooldown window: includes the new check's reason and 1m wait.
        hub.guests.update(0, |g| {
            g.left_reason.clear();
            g.disconnect_pending = false;
        });
        events.clear();
        hub.flag(
            0,
            Check::Ground,
            1.0,
            "claims the ground in the air",
            &mut events,
        );
        assert_eq!(
            hub.guests[0].left_reason,
            "Kicked by the server's anticheat: invalid movement (disable movement or flight mods). Try again in 1m."
        );

        // Reconnect during the cooldown keeps the same helpful reason alongside the remaining wait.
        hub.guests.update(0, |g| {
            g.left_reason.clear();
            g.disconnect_pending = false;
        });
        assert!(hub.anticheat_reject_cooldown(conn, uuid));
        assert!(
            hub.guests[0].left_reason.starts_with(
                "Kicked by the server's anticheat: invalid movement (disable movement or flight mods). Try again in "
            ),
            "unexpected cooldown message: {}",
            hub.guests[0].left_reason
        );

        // When no check is stored on the cooldown entry, reconnect falls back cleanly.
        let ac = hub.anticheat.as_deref_mut().unwrap();
        let now = Instant::now();
        ac.record_kick_cooldown(99, None, now);
        ac.record_kick_cooldown(99, None, now);
        hub.guests.update(0, |g| {
            g.left_reason.clear();
            g.disconnect_pending = false;
        });
        assert!(hub.anticheat_reject_cooldown(conn, 99));
        assert!(
            hub.guests[0]
                .left_reason
                .starts_with("Kicked by the server's anticheat. Try again in "),
            "unexpected fallback message: {}",
            hub.guests[0].left_reason
        );
    }

    #[test]
    fn moving_piston_near_player_excuses_ground_claim() {
        assert!(near_moving_piston(
            &[([10, 70, -5], ())],
            [10.5, 71.8, -4.5]
        ));
        assert!(!near_moving_piston(
            &[([10, 70, -5], ())],
            [20.5, 71.8, -4.5]
        ));
    }
}
