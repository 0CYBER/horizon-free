//! Players that are about to arrive from another server, and a connected
//! player read out of this one and sent away: the control endpoint's
//! `player-expect`, `player-drop`, `player-export`, `player-release` and
//! `player-confirm` (`game/interface/dedicated/transfer.rs` runs them; `player-import` is
//! `import.rs`'s), and `transfer-status`, the counts a proxy reads before it sends
//! players here.
//!
//! A proxy that moves a player between two servers first tells the target
//! server who is coming (`player-expect <uuid>`); the player's next login is then
//! taken in as a *held* player: connected, receiving the world, but not
//! simulated, shown or announced until the hand-over finishes. It reads the
//! player out of the source (`player-export <uuid> [freeze]`). Nothing here may
//! last without bound, because a proxy that dies in the middle of a move leaves
//! its expectations, its held players and its freezes behind: every expectation
//! expires, the table has a size cap, a held player is dropped and a freeze is
//! let go by themselves.
//!
//! All of it is off unless `server.toml`'s `[transfer]` turns it on
//! (horizon-server passes it to the game as `--transfers`, [`Settings`]). While
//! it is off the hub has no [`Transfers`], every request is refused and nothing
//! is done on a tick. It has nothing to do with vanilla's `accepts-transfers`,
//! which is about the transfer packet a server sends a client.
use super::hub::Hub;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// `server.toml`'s `[transfer]`, as horizon-server passes it: `--transfers
/// expect_seconds=10,max_expect_seconds=60,max_expected=64,max_freeze_seconds=30,max_hold_seconds=60,stop_wait_seconds=10`.
/// A key left out keeps its default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// How long an expectation lives when the request names no time.
    pub expect: Duration,
    /// The longest an expectation may be asked to live.
    pub max_expect: Duration,
    /// The most expectations the table keeps at once.
    pub max_expected: usize,
    /// Server ticks a player may stay frozen for a hand-over: a proxy that dies
    /// in the middle of one must not leave the player stuck.
    pub max_freeze_ticks: u64,
    /// Server ticks a held player may wait for its hand-over before the server
    /// drops it.
    pub max_hold_ticks: u64,
    /// How long a stop waits for a proxy to move the players out ([`StopWait`]); zero stops at once.
    pub stop_wait: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            expect: Duration::from_secs(10),
            max_expect: Duration::from_secs(60),
            max_expected: 64,
            max_freeze_ticks: 20 * 30,
            max_hold_ticks: 20 * 60,
            stop_wait: Duration::from_secs(10),
        }
    }
}

impl Settings {
    /// Reads `--transfers`' value: `key=value` pairs separated by commas, each a
    /// whole number above zero, but `stop_wait_seconds`, which is zero to [`MAX_STOP_WAIT`].
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut s = Self::default();
        for pair in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (key, value) = pair
                .split_once('=')
                .ok_or_else(|| format!("{pair:?} is not key=value"))?;
            let key = key.trim();
            let n: u64 = value
                .trim()
                .parse()
                .ok()
                .filter(|n| *n > 0 || key == "stop_wait_seconds")
                .ok_or_else(|| format!("{key} must be a whole number above zero"))?;
            match key {
                "stop_wait_seconds" if n > MAX_STOP_WAIT.as_secs() => {
                    return Err(format!(
                        "stop_wait_seconds is above {}",
                        MAX_STOP_WAIT.as_secs()
                    ));
                }
                "stop_wait_seconds" => s.stop_wait = Duration::from_secs(n),
                "expect_seconds" => s.expect = Duration::from_secs(n),
                "max_expect_seconds" => s.max_expect = Duration::from_secs(n),
                "max_expected" => {
                    s.max_expected = usize::try_from(n).map_err(|_| "max_expected is too large")?
                }
                "max_hold_seconds" => {
                    s.max_hold_ticks = n.checked_mul(20).ok_or("max_hold_seconds is too large")?
                }
                "max_freeze_seconds" => {
                    s.max_freeze_ticks =
                        n.checked_mul(20).ok_or("max_freeze_seconds is too large")?
                }
                other => return Err(format!("unknown setting {other:?}")),
            }
        }
        if s.expect > s.max_expect {
            return Err("expect_seconds is above max_expect_seconds".into());
        }
        // A stop's wait is cut at STOP_WAIT_LIMIT: past it, no hand-over could start during the wait.
        if !s.stop_wait.is_zero()
            && s.stop_wait.as_secs() + s.max_freeze_ticks / 20 > STOP_WAIT_LIMIT.as_secs()
        {
            return Err(format!(
                "stop_wait_seconds and max_freeze_seconds add up to more than {}",
                STOP_WAIT_LIMIT.as_secs()
            ));
        }
        Ok(s)
    }
}

/// What a server with transfers on keeps: its settings and the players it was
/// told to expect. The table is shared with the network threads, which use an
/// expectation up when a login starts.
#[derive(Debug)]
pub struct Transfers {
    pub settings: Settings,
    pub expected: Arc<Mutex<Expectations>>,
    /// The server has begun to stop (`/stop` or a stop signal; the game sets it, and a stop is not
    /// taken back): no player is expected, imported or placed any more, but the players here can
    /// still be exported and released, which is their way out.
    pub stopping: bool,
    /// The wait of that stop, while it lasts.
    pub stop_wait: Option<StopWait>,
}

impl Transfers {
    pub fn new(settings: Settings) -> Self {
        let expected = Arc::new(Mutex::new(Expectations::new(
            settings.max_expected,
            settings.max_expect,
        )));
        Self {
            settings,
            expected,
            stopping: false,
            stop_wait: None,
        }
    }

    /// The table, locked. A thread that panicked while holding it left it
    /// whole: every change is one map operation.
    pub fn table(&self) -> std::sync::MutexGuard<'_, Expectations> {
        self.expected.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The longest `stop_wait_seconds` may be.
pub const MAX_STOP_WAIT: Duration = Duration::from_secs(60);

/// The longest a stop waits, a hand-over's freeze included: horizon-server kills a game that has not
/// stopped within 120 s (its `STOP_TIMEOUT`), and the saves need the rest.
pub const STOP_WAIT_LIMIT: Duration = Duration::from_secs(90);

/// A stop with `[transfer]` on and players here waits, so a proxy told the server is stopping
/// (`server/stopping`) can move them out first: no login comes in, the server ticks on and answers the
/// proxy's requests. The wait ends as soon as no player is left, at `until` when no hand-over is frozen,
/// and at `limit` whatever is under way: `until` and a freeze's longest time, so a hand-over started in
/// time can finish, within [`STOP_WAIT_LIMIT`]. No freeze starts that the limit would cut: a player whose
/// source saved it after the target placed it would be on both servers.
///
/// A freeze lasts `max_freeze_ticks` ticks, not seconds: its length in time is reckoned at the tick
/// length the server has now (`period`, [`tick_period`]), which the game sets again at every tick, so a
/// slow server or `/tick rate 10` refuses a freeze sooner. A server that slows down after a freeze began
/// can still reach the limit with it: that is the warning of the stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StopWait {
    pub until: Instant,
    pub limit: Instant,
    freeze_ticks: u64,
    /// The length of a tick now.
    pub period: Duration,
}

impl StopWait {
    /// The wait of a stop at `now`, if the settings make one, with ticks of `period`.
    pub fn start(settings: &Settings, now: Instant, period: Duration) -> Option<Self> {
        let freeze = freeze_time(settings.max_freeze_ticks, period);
        (!settings.stop_wait.is_zero()).then(|| Self {
            until: now + settings.stop_wait,
            limit: now
                + settings
                    .stop_wait
                    .saturating_add(freeze)
                    .min(STOP_WAIT_LIMIT),
            freeze_ticks: settings.max_freeze_ticks,
            period,
        })
    }

    /// Whether the stop goes on now, with these players placed and frozen here.
    pub fn over(&self, now: Instant, placed: usize, frozen: usize) -> bool {
        placed == 0 || (now >= self.until && frozen == 0) || now >= self.limit
    }

    /// Whether a hand-over that starts now would end before the limit, at the tick length of now.
    pub fn may_freeze(&self, now: Instant) -> bool {
        now.checked_add(freeze_time(self.freeze_ticks, self.period))
            .is_some_and(|end| end <= self.limit)
    }
}

/// How long `ticks` ticks of `period` take.
fn freeze_time(ticks: u64, period: Duration) -> Duration {
    period.saturating_mul(u32::try_from(ticks).unwrap_or(u32::MAX))
}

/// The length of a tick: the rate's (`target`, which `/tick rate` sets), or longer when the server
/// is slower than that (`tps`, the ticks it made a second lately; 0 when unknown).
pub fn tick_period(target: Duration, tps: f64) -> Duration {
    let measured = if tps > 0.0 {
        Duration::try_from_secs_f64(1.0 / tps).unwrap_or(Duration::MAX)
    } else {
        Duration::ZERO
    };
    measured.max(target)
}

/// The players placed here (a player a `moved` release took out is not counted) and those of them
/// frozen for a hand-over.
pub fn placed_and_frozen(hub: &Hub) -> (usize, usize) {
    let here = || hub.guests.iter().filter(|g| g.placed && !g.released);
    (
        here().count(),
        here().filter(|g| g.handover.is_some()).count(),
    )
}

/// The log line of a stop that waits.
pub fn stop_wait_line(wait: Duration) -> String {
    format!(
        "Stopping in {} s: a proxy may move the players out first",
        wait.as_secs()
    )
}

/// Why an expectation could not be recorded.
#[derive(Debug, PartialEq, Eq)]
pub enum ExpectError {
    /// The table is full of live expectations.
    Full,
}

/// The players a server was told to expect, by unique id.
#[derive(Debug)]
pub struct Expectations {
    until: HashMap<u128, Instant>,
    max: usize,
    max_ttl: Duration,
}

impl Default for Expectations {
    fn default() -> Self {
        let s = Settings::default();
        Self::new(s.max_expected, s.max_expect)
    }
}

impl Expectations {
    pub fn new(max: usize, max_ttl: Duration) -> Self {
        Self {
            until: HashMap::new(),
            max,
            max_ttl,
        }
    }

    /// Records that `uuid` will log in within `ttl` (cut to the longest time
    /// allowed). A second request for the same player replaces the first one's
    /// deadline. Returns whether the player was already expected.
    pub fn expect(&mut self, uuid: u128, ttl: Duration, now: Instant) -> Result<bool, ExpectError> {
        self.expire(now);
        if !self.until.contains_key(&uuid) && self.until.len() >= self.max {
            return Err(ExpectError::Full);
        }
        let deadline = now + ttl.min(self.max_ttl);
        Ok(self.until.insert(uuid, deadline).is_some())
    }

    /// Uses up the expectation of `uuid`, and says whether it was still alive:
    /// the login that starts takes it, and a second login of the same player
    /// finds none.
    pub fn take(&mut self, uuid: u128, now: Instant) -> bool {
        self.take_until(uuid, now).is_some()
    }

    /// [`Self::take`], giving the deadline of the expectation used up, for
    /// [`Self::put_back`].
    pub fn take_until(&mut self, uuid: u128, now: Instant) -> Option<Instant> {
        self.until.remove(&uuid).filter(|deadline| now < *deadline)
    }

    /// Gives back an expectation a login used up and that did not reach play (it
    /// failed in configuration), with its own deadline: the proxy's next attempt
    /// within that time is still expected. Nothing is put back once its time has
    /// passed, over a newer expectation of the same player, or into a full table.
    pub fn put_back(&mut self, uuid: u128, deadline: Instant, now: Instant) {
        if now < deadline && !self.until.contains_key(&uuid) && self.until.len() < self.max {
            self.until.insert(uuid, deadline);
        }
    }

    /// Forgets the expectation of `uuid`. Returns whether there was one.
    pub fn forget(&mut self, uuid: u128) -> bool {
        self.until.remove(&uuid).is_some()
    }

    /// Drops the expectations whose time has passed and returns them, so the
    /// caller can log that the player never came.
    pub fn expire(&mut self, now: Instant) -> Vec<u128> {
        let gone: Vec<u128> = self
            .until
            .iter()
            .filter(|(_, deadline)| now >= **deadline)
            .map(|(uuid, _)| *uuid)
            .collect();
        for uuid in &gone {
            self.until.remove(uuid);
        }
        gone
    }

    /// The longest an expectation may live.
    pub fn max_ttl(&self) -> Duration {
        self.max_ttl
    }

    /// How many expectations are recorded (some may be past their time but not
    /// yet swept).
    pub fn len(&self) -> usize {
        self.until.len()
    }

    /// How many expectations are still alive at `now`, without sweeping the others.
    pub fn alive(&self, now: Instant) -> usize {
        self.holding(None, now)
    }

    /// The places the live expectations of players other than `except` hold at `now`.
    pub fn holding(&self, except: Option<u128>, now: Instant) -> usize {
        self.until
            .iter()
            .filter(|(uuid, deadline)| Some(**uuid) != except && now < **deadline)
            .count()
    }

    pub fn is_empty(&self) -> bool {
        self.until.is_empty()
    }
}

/// The version of the record `player-export` answers with.
pub const RECORD_VERSION: i64 = 1;

/// A hand-over in progress on the source: the player was exported with
/// `freeze`. Its id names it in the later requests, and its record is what
/// every later export answers with until it ends, the same bytes each time,
/// so a proxy that lost the reply can ask again.
#[derive(Clone, Debug, PartialEq)]
pub struct Handover {
    pub id: u128,
    /// The hub tick the freeze started at.
    pub since: u64,
    pub record: serde_json::Value,
}

/// A hand-over id as a reply writes it: 32 lowercase hexadecimal digits.
pub fn handover_text(id: u128) -> String {
    format!("{id:032x}")
}

/// A hand-over id from a request: 32 hexadecimal digits.
pub fn parse_handover(text: &str) -> Option<u128> {
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(text, 16).ok()
}

/// A new hand-over id, from the operating system's secure randomness.
fn new_handover_id() -> Result<u128, String> {
    let mut bytes = [0u8; 16];
    horizon_protocol::crypto::random_bytes(&mut bytes).map_err(|e| e.to_string())?;
    Ok(u128::from_le_bytes(bytes))
}

/// Whether a held player that joined at tick `since` has waited too long at tick
/// `now` for its hand-over, for a wait of at most `max` ticks.
pub fn held_too_long(since: u64, now: u64, max: u64) -> bool {
    now.saturating_sub(since) >= max
}

/// Whether a player frozen at tick `since` has been frozen too long at tick
/// `now`, for a freeze of at most `max` ticks.
pub fn frozen_too_long(since: u64, now: u64, max: u64) -> bool {
    now.saturating_sub(since) >= max
}

/// `player-export <uuid> freeze` during a stop's wait: refused once a hand-over that starts now could
/// not finish before the stop's limit ([`StopWait`]). A player already frozen is answered as before.
pub fn check_freeze(hub: &Hub, i: usize, now: Instant) -> Result<(), &'static str> {
    let wait = hub.transfers.as_ref().and_then(|t| t.stop_wait);
    if hub.guests[i].handover.is_none() && wait.is_some_and(|w| !w.may_freeze(now)) {
        return Err("the server is stopping: no hand-over starts this late");
    }
    Ok(())
}

/// Why the connected player `uuid` cannot be exported now, or the index of its
/// guest. A held player is not exportable: it has no state of its own yet.
pub fn check_exportable(hub: &Hub, uuid: u128) -> Result<usize, &'static str> {
    let Some(i) = hub.guests.iter().position(|g| g.uuid == uuid) else {
        return Err("that player is not connected to this server");
    };
    let g = &hub.guests[i];
    if g.held {
        Err("that player is held: it has not been handed over yet")
    } else if !g.placed {
        Err("that player has not finished joining")
    } else if !g.left_reason.is_empty() {
        Err("that player is leaving")
    } else if g.vehicle.is_some() {
        Err("that player is riding")
    } else if g.sleeping {
        Err("that player is asleep")
    } else if g.dead {
        Err("that player is dead")
    } else {
        Ok(i)
    }
}

/// What a record carries besides the player compound: the JSON the server keeps
/// for the player's advancements and statistics (null where it keeps none).
#[derive(Clone, Debug, Default)]
pub struct Records {
    pub advancements: serde_json::Value,
    pub stats: serde_json::Value,
}

/// The record of the player at guest index `i` (which [`check_exportable`] gave,
/// with its menus closed and its attachments in place): the player compound as
/// the server saves it, as the uncompressed NBT of the compound in base64, its
/// advancements and statistics, and the few values a proxy reads without opening
/// it. With `freeze`, a hand-over starts: the record gets an id, the player's
/// own inputs stop being acted on until the hand-over ends, and every later
/// export answers with this same record. A player already frozen is answered
/// with its hand-over's record, whatever `freeze` says.
pub fn export_record(
    hub: &mut Hub,
    i: usize,
    freeze: bool,
    records: Records,
) -> Result<serde_json::Value, String> {
    use horizon_core::nbt::{Limits, NamedTag, write_named};
    if let Some(h) = &hub.guests[i].handover {
        return Ok(h.record.clone());
    }
    let id = freeze.then(new_handover_id).transpose()?;
    let g = &hub.guests[i];
    let tag = super::playerdata::player_tag(g);
    let bytes = write_named(
        &NamedTag {
            name: "".into(),
            tag,
        },
        Limits::saved(),
    )
    .map_err(|e| e.to_string())?;
    let velocity = g
        .motion
        .as_ref()
        .map_or([0.0; 3], |m| [m.velocity.x, m.velocity.y, m.velocity.z]);
    let record = serde_json::json!({
        "version": RECORD_VERSION,
        "data_version": horizon_world::DATA_VERSION,
        "handover": id.map(handover_text),
        "uuid": horizon_protocol::crypto::uuid_string(g.uuid),
        "name": g.name,
        "dimension": g.dimension,
        "position": g.position,
        "rotation": [g.yaw, g.pitch],
        "velocity": velocity,
        "game_mode": g.game_mode,
        "player": super::base64(&bytes),
        "advancements": records.advancements,
        "stats": records.stats,
    });
    if let Some(id) = id {
        let since = hub.ticks;
        hub.guests.update(i, |g| {
            if !g.transfer_unresolved.contains(&id) {
                g.transfer_unresolved.push(id);
            }
            g.handover = Some(Handover {
                id,
                since,
                record: record.clone(),
            });
            // Queued `player_move_packet` reports must not reach listeners after the snapshot.
            g.move_packet_queue.clear();
        });
    }
    Ok(record)
}

/// The reply to an export: the record and, while the player is frozen, the ticks left
/// before its hand-over ends by itself (`freeze_ticks_left`), so that a proxy does not
/// commit on the target so late that its `moved` would come after the end. The count is
/// beside the record, which stays the same bytes from one export to the next.
pub fn export_reply(hub: &Hub, i: usize, record: serde_json::Value) -> serde_json::Value {
    let left = hub.guests[i]
        .handover
        .as_ref()
        .zip(hub.transfers.as_ref())
        .map(|(h, t)| {
            t.settings
                .max_freeze_ticks
                .saturating_sub(hub.ticks.saturating_sub(h.since))
        });
    let mut reply = serde_json::json!({ "ok": true, "record": record });
    if let Some(left) = left {
        reply["freeze_ticks_left"] = left.into();
    }
    reply
}

/// The log line for a proxy's `player-*` request and what became of it, with its level.
/// `name` is the player's name when the server knows it. Only the player's id and a few
/// words of the outcome are written: never the record, which is large and is the player's.
pub fn request_log(
    verb: &str,
    name: Option<&str>,
    args: &str,
    reply: &serde_json::Value,
) -> (&'static str, String) {
    let mut words = args.split_whitespace();
    let id = words.next().unwrap_or("");
    let who = match (parse_uuid(id), name) {
        (Some(u), Some(name)) => format!("{name} ({})", horizon_protocol::crypto::uuid_string(u)),
        (Some(u), None) => horizon_protocol::crypto::uuid_string(u),
        (None, _) => format!("{id:?}"),
    };
    if let Some(why) = reply.get("error").and_then(serde_json::Value::as_str) {
        return ("WARN", format!("{verb} {who}: refused: {why}"));
    }
    let flag = |key: &str| reply.get(key).and_then(serde_json::Value::as_bool);
    // The hand-over a request names (release, confirm, drop) or a reply gives (export,
    // import): it ties the lines of one hand-over together on both servers.
    let named = words.next();
    let handover = |given: Option<&serde_json::Value>| {
        given
            .and_then(serde_json::Value::as_str)
            .or(named.filter(|w| parse_handover(w).is_some()))
            .map_or(String::new(), |id| format!(", hand-over {id}"))
    };
    let details = match verb {
        "player-expect" => format!(
            "expected for {} s{}",
            reply["ttl_seconds"],
            if flag("renewed") == Some(true) {
                " (renewed)"
            } else {
                ""
            }
        ),
        "player-export" => format!(
            "record of {} bytes{}",
            reply["record"]["player"]
                .as_str()
                .map_or(0, |p| p.len() / 4 * 3),
            match reply["record"]["handover"].as_str() {
                Some(id) => format!(", frozen, hand-over {id}"),
                None => ", a read".to_owned(),
            }
        ),
        "player-import" => format!(
            "parts {}, placed {}, announced {}, recentered {}{}",
            reply["parts"]
                .as_array()
                .map(|p| p
                    .iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(","))
                .unwrap_or_default(),
            flag("placed").unwrap_or(false),
            flag("announced").unwrap_or(false),
            flag("recentered").unwrap_or(false),
            handover(reply.get("handover")),
        ),
        "player-confirm" => format!(
            "placed, announced {}{}",
            flag("announced").unwrap_or(false),
            handover(None)
        ),
        "player-release" => match reply.get("released").and_then(serde_json::Value::as_str) {
            Some("moved") => format!(
                "moved, announced {}{}",
                flag("announced").unwrap_or(false),
                handover(None)
            ),
            other => format!("{}{}", other.unwrap_or("released"), handover(None)),
        },
        "player-drop" => format!(
            "held {}, expected {}{}",
            flag("held").unwrap_or(false),
            flag("expected").unwrap_or(false),
            handover(None)
        ),
        _ => "done".to_owned(),
    };
    // A retry after the commit, whose reply was lost: nothing was done again.
    let retried = if flag("retried") == Some(true) {
        " (a retry: nothing done again)"
    } else {
        ""
    };
    ("INFO", format!("{verb} {who}: ok, {details}{retried}"))
}

/// The line written when a player is held: it logged in as the player a proxy expected.
pub fn held_line(name: &str) -> String {
    format!("{name} is held: it arrives from another server")
}

/// The line written when a held player is let into the world.
pub fn placed_line(name: &str) -> String {
    format!("{name} placed: it has arrived from another server")
}

/// The line written when a held player's connection ends before it was placed: it was
/// never announced, so it has no "left the game".
pub fn dropped_line(name: &str, reason: &str) -> String {
    format!("{name} was dropped while held: {reason}")
}

/// A unique id as text, with or without dashes.
pub fn parse_uuid(text: &str) -> Option<u128> {
    let plain: String = text.chars().filter(|c| *c != '-').collect();
    if plain.len() != 32 || !plain.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(&plain, 16).ok()
}

fn error(message: &str) -> serde_json::Value {
    serde_json::json!({ "error": message })
}

/// The reply to every `player-*` request on a server with transfers off.
pub const OFF: &str = "transfers are off on this server";

/// The reply to `player-expect` when the players here and those expected take every place.
pub const FULL: &str = "the server is full";

/// The reply to `player-expect`, `player-import` and `player-confirm` once the server has begun
/// to stop: a player must not arrive on a server that is about to close.
pub const STOPPING: &str = "the server is stopping";

/// `player-expect <uuid> [seconds]`: the player will log in within that time
/// (`[transfer]`'s `expect_seconds` by default, `max_expect_seconds` at most).
/// The reply says whether an earlier expectation was renewed. The login uses
/// the expectation up when it starts; one that no login used is reported when
/// it runs out. Each expectation holds a place: once the places the player limit
/// counts and those of the other expected players reach `max-players`, the
/// request is refused as full, unless the player is an op who bypasses the limit
/// (`PlayerList.canPlayerLogin`). It is refused too once the server has begun to stop.
pub fn expect_request(hub: &mut Hub, args: &str, now: Instant) -> serde_json::Value {
    let Some(transfers) = &hub.transfers else {
        return error(OFF);
    };
    if transfers.stopping {
        return error(STOPPING);
    }
    let mut parts = args.split_whitespace();
    let Some(uuid) = parts.next().and_then(parse_uuid) else {
        return error("player-expect needs the player's unique id");
    };
    let ttl = match parts.next() {
        None => transfers.settings.expect,
        Some(seconds) => match seconds.parse::<u64>() {
            Ok(s) if s > 0 => Duration::from_secs(s),
            _ => return error("the time must be a number of seconds above zero"),
        },
    };
    if parts.next().is_some() {
        return error("player-expect takes a unique id and at most a time");
    }
    if hub.guests.iter().any(|g| g.uuid == uuid) {
        return error("that player is already connected to this server");
    }
    let shared = &hub.lan.shared;
    let (online, max_players) = (shared.online(), shared.max_players());
    let bypass = shared
        .config
        .bypasses_limit
        .as_ref()
        .is_some_and(|b| b(uuid));
    let mut table = transfers.table();
    // A renewal holds no second place.
    if !bypass && online + table.holding(Some(uuid), now) >= max_players {
        return error(FULL);
    }
    match table.expect(uuid, ttl, now) {
        Ok(renewed) => serde_json::json!({
            "ok": true,
            "renewed": renewed,
            "ttl_seconds": ttl.min(table.max_ttl()).as_secs(),
        }),
        Err(ExpectError::Full) => error("too many players are expected at once"),
    }
}

/// `transfer-status`: what a proxy reads before it sends players here. The players placed, held
/// and expected, the hand-overs under way, the places taken (what the player limit counts: the
/// placed, the held and the logins still joining) and the limit, and whether a login would be
/// refused as full. Counts only: no name, no unique id.
pub fn status_request(hub: &Hub, now: Instant) -> serde_json::Value {
    let Some(transfers) = &hub.transfers else {
        return error(OFF);
    };
    let (online, max_players) = (hub.lan.shared.online(), hub.lan.shared.max_players());
    let (placed, frozen) = placed_and_frozen(hub);
    serde_json::json!({
        "ok": true,
        "players": placed,
        "held": hub.guests.iter().filter(|g| g.held).count(),
        "expected": transfers.table().alive(now),
        "frozen": frozen,
        "online": online,
        "max_players": max_players,
        "full": online >= max_players,
        "stopping": transfers.stopping,
    })
}

/// `player-drop <uuid> [hand-over]`: forgets the expectation of that player, and
/// disconnects it if it is already held, without a save or a word to anyone. With a
/// hand-over id, the held player must be the one whose record of that hand-over was
/// imported: a late drop of an older hand-over leaves a newer one alone. Before any
/// import there is no id to name, and the drop goes by the unique id alone.
pub fn drop_request(hub: &mut Hub, args: &str) -> serde_json::Value {
    if hub.transfers.is_none() {
        return error(OFF);
    }
    let mut parts = args.split_whitespace();
    let Some(uuid) = parts.next().and_then(parse_uuid) else {
        return error("player-drop needs the player's unique id");
    };
    let id = match parts.next() {
        None => None,
        Some(text) => match parse_handover(text) {
            Some(id) => Some(id),
            None => return error("player-drop takes a unique id and at most a hand-over id"),
        },
    };
    if parts.next().is_some() {
        return error("player-drop takes a unique id and at most a hand-over id");
    }
    if let Some(id) = id
        && let Err(why) = hub.imported_arrival(uuid, id)
    {
        return error(why);
    }
    let held = hub.drop_held(uuid);
    let expected = hub
        .transfers
        .as_ref()
        .is_some_and(|t| t.table().forget(uuid));
    if !held && !expected {
        return error("no player with that unique id is held or expected");
    }
    serde_json::json!({ "ok": true, "held": held, "expected": expected })
}

/// `player-confirm <uuid> <hand-over>`: the held player whose record of that hand-over was
/// imported, ready to be placed (`Hub::imported_arrival`). The game writes its file, then places
/// it (`Hub::confirm_arrival`). Until then `player-drop` removes it without a save or a word to
/// anyone. Once the server has begun to stop it is refused, though a retry after the commit is
/// still answered.
pub fn confirm_args(hub: &Hub, args: &str) -> Result<(u128, u128), String> {
    let mut parts = args.split_whitespace();
    let Some(uuid) = parts.next().and_then(parse_uuid) else {
        return Err("player-confirm needs the player's unique id".into());
    };
    let Some(id) = parts.next().and_then(parse_handover) else {
        return Err("player-confirm needs the hand-over id of the record".into());
    };
    if parts.next().is_some() {
        return Err("player-confirm takes a unique id and a hand-over id".into());
    }
    if hub.placed_arrival(uuid, id).is_none() {
        if hub.transfers.as_ref().is_some_and(|t| t.stopping) {
            return Err(STOPPING.into());
        }
        hub.imported_arrival(uuid, id)?;
    }
    Ok((uuid, id))
}

/// `player-release <uuid> <hand-over> moved [announce]` or `player-release <uuid> <hand-over>
/// abort`: ends the hand-over the export with `freeze` started. `moved` takes the player out of
/// the world, saving nothing and, unless `announce`, without the "left the game" line; `abort`
/// lets it go on as it was. Both name the hand-over, so a late or repeated request for one that
/// is over touches nothing.
pub fn release_request(hub: &mut Hub, args: &str) -> serde_json::Value {
    let mut parts = args.split_whitespace();
    let Some(uuid) = parts.next().and_then(parse_uuid) else {
        return error("player-release needs the player's unique id");
    };
    let Some(id) = parts.next().and_then(parse_handover) else {
        return error("player-release needs the hand-over id the export gave");
    };
    let how = parts.next();
    let announce = match (how, parts.next()) {
        (Some("moved"), None) => false,
        (Some("moved"), Some("announce")) => true,
        (Some("abort"), None) => false,
        _ => {
            return error(
                "player-release <uuid> <hand-over> is followed by moved [announce] or abort",
            );
        }
    };
    if parts.next().is_some() {
        return error(
            "player-release takes a unique id, a hand-over id, moved or abort, and at most announce",
        );
    }
    if how == Some("moved") {
        return match hub.release_moved(uuid, id, announce) {
            Ok(()) => serde_json::json!({
                "ok": true,
                "released": "moved",
                "announced": announce,
            }),
            Err(why) => error(why),
        };
    }
    match hub.handover_of(uuid, id) {
        Ok(i) => {
            // The player stays here: this hand-over is settled, an earlier unsettled one is not.
            hub.guests.update(i, |g| {
                g.handover = None;
                g.transfer_unresolved.retain(|&u| u != id);
            });
            serde_json::json!({ "ok": true, "released": "abort" })
        }
        Err(why) => error(why),
    }
}

#[cfg(test)]
#[path = "arrivals_tests.rs"]
mod tests;

/// The hub's side: the requests, the record and the freeze.
#[cfg(test)]
#[path = "arrivals/tests/hub.rs"]
mod hub_tests;
